import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

const sha = "a".repeat(40);
const other = "b".repeat(40);
const tag = "co-canvas@1.2.3";
const mock = `#!/usr/bin/env node
const fs = require('node:fs');
const file = process.env.MOCK_STATE;
const state = JSON.parse(fs.readFileSync(file));
const args = process.argv.slice(2);
state.calls.push([process.argv[1].split('/').pop(), ...args]);
if (process.argv[1].endsWith('/git')) {
  if (state.tag) console.log(state.tag + '\\trefs/tags/${tag}');
} else if (args[0] === 'api' && args.includes('--slurp')) {
  console.log(JSON.stringify([[...(state.release ? [state.release] : [])]]));
} else if (args[0] === 'api' && args.includes('POST')) {
  if (state.tag) process.exit(1);
  state.tag = args.find(a => a.startsWith('sha=')).slice(4);
} else if (args[0] === 'release' && args[1] === 'create') {
  state.release = { tag_name: '${tag}', draft: true, target_commitish: args[args.indexOf('--target') + 1], assets: [] };
} else if (args[0] === 'release' && args[1] === 'view') {
  console.log(state.release.draft);
} else if (args[0] === 'release' && args[1] === 'upload') {
  const crypto = require('node:crypto');
  const path = require('node:path');
  const name = path.basename(args[3]);
  if (args.includes('--clobber') || state.release.assets.some(asset => asset.name === name)) process.exit(1);
  const digest = 'sha256:' + crypto.createHash('sha256').update(fs.readFileSync(args[3])).digest('hex');
  state.release.assets.push({ name, digest });
  if (state.failAfterUpload) {
    state.failAfterUpload = false;
    fs.writeFileSync(file, JSON.stringify(state));
    process.exit(1);
  }
} else if (args[0] === 'release' && args[1] === 'edit') {
  state.release.draft = false;
}
fs.writeFileSync(file, JSON.stringify(state));
`;

function scenario(initial, check) {
  const root = mkdtempSync(join(tmpdir(), "release-publish-"));
  try {
    for (const dir of ["scripts", "apps/cli", "dist-release", "bin"])
      mkdirSync(join(root, dir), { recursive: true });
    copyFileSync(
      new URL("./release-publish.sh", import.meta.url),
      join(root, "scripts/release-publish.sh"),
    );
    writeFileSync(join(root, "apps/cli/package.json"), JSON.stringify({ version: "1.2.3" }));
    writeFileSync(join(root, "apps/cli/CHANGELOG.md"), "## 1.2.3\nRelease notes\n");
    for (const arch of ["arm64", "x64"])
      writeFileSync(join(root, `dist-release/co-canvas-1.2.3-macos-${arch}.dmg`), arch);
    for (const command of ["gh", "git"]) {
      writeFileSync(join(root, "bin", command), mock);
      chmodSync(join(root, "bin", command), 0o755);
    }
    const statePath = join(root, "state.json");
    if (initial.release && !initial.release.assets) initial.release.assets = [];
    writeFileSync(statePath, JSON.stringify({ calls: [], ...initial }));
    const run = () =>
      spawnSync("bash", [join(root, "scripts/release-publish.sh")], {
        encoding: "utf8",
        env: {
          ...process.env,
          PATH: `${join(root, "bin")}:${process.env.PATH}`,
          MOCK_STATE: statePath,
          GITHUB_SHA: sha,
          GITHUB_ACTIONS: "true",
          GITHUB_REPOSITORY: "owner/repo",
        },
      });
    check(run, () => JSON.parse(readFileSync(statePath, "utf8")));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test("creates tag before a new draft and rerun leaves published release unchanged", () => {
  scenario({}, (run, state) => {
    const result = run();
    assert.equal(result.status, 0, result.stderr);
    const saved = state();
    assert.equal(saved.tag, sha);
    assert.equal(saved.release.draft, false);
    const post = saved.calls.findIndex((call) => call.includes("POST"));
    const create = saved.calls.findIndex((call) => call[1] === "release" && call[2] === "create");
    assert.ok(post >= 0 && post < create);
    const second = run();
    assert.equal(second.status, 0, second.stderr);
    const newCalls = state().calls.slice(saved.calls.length);
    assert.ok(newCalls.every((call) => call[1] !== "release" && !call.includes("POST")));
  });
});

test("repairs a missing draft tag only when the draft targets the current commit", () => {
  for (const target of [sha, other]) {
    scenario(
      { release: { tag_name: tag, draft: true, target_commitish: target } },
      (run, state) => {
        const result = run();
        assert.equal(result.status, target === sha ? 0 : 1, result.stderr);
        assert.equal(state().tag, target === sha ? sha : undefined);
        if (target !== sha)
          assert.ok(!state().calls.some((call) => call.includes("POST") || call[1] === "release"));
      },
    );
  }
});

test("rejects a tag pointing to a different commit without changing the draft", () => {
  scenario(
    { tag: other, release: { tag_name: tag, draft: true, target_commitish: sha } },
    (run, state) => {
      const result = run();
      assert.notEqual(result.status, 0);
      assert.equal(state().release.draft, true);
      assert.ok(!state().calls.some((call) => call.includes("POST") || call[1] === "release"));
    },
  );
});

test("resumes with an existing matching tag, with or without a draft", () => {
  for (const release of [undefined, { tag_name: tag, draft: true, target_commitish: sha }]) {
    scenario({ tag: sha, release }, (run, state) => {
      const result = run();
      assert.equal(result.status, 0, result.stderr);
      assert.equal(state().release.draft, false);
      assert.ok(!state().calls.some((call) => call.includes("POST")));
      assert.equal(
        state().calls.some((call) => call[1] === "release" && call[2] === "create"),
        !release,
      );
    });
  }
});

test("retries after an upload without replacing the matching asset", () => {
  scenario({ failAfterUpload: true }, (run, state) => {
    assert.notEqual(run().status, 0);
    assert.equal(state().release.assets.length, 1);
    const retry = run();
    assert.equal(retry.status, 0, retry.stderr);
    assert.equal(state().release.assets.length, 3);
    assert.ok(state().calls.every((call) => !call.includes("--clobber")));
  });
});

test("refuses an existing asset with a different or unavailable digest", () => {
  for (const digest of [`sha256:${"b".repeat(64)}`, null]) {
    scenario(
      {
        tag: sha,
        release: {
          tag_name: tag,
          draft: true,
          target_commitish: sha,
          assets: [{ name: "co-canvas-1.2.3-macos-arm64.dmg", digest }],
        },
      },
      (run, state) => {
        const result = run();
        assert.notEqual(result.status, 0);
        assert.match(result.stderr, /different or unavailable digest/);
        assert.match(result.stderr, /rerun only the failed publish job/);
        assert.ok(
          !state().calls.some(
            (call) => call[1] === "release" && ["upload", "edit"].includes(call[2]),
          ),
        );
      },
    );
  }
});
