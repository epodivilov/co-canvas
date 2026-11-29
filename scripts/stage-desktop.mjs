import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const targets = {
  "aarch64-apple-darwin": "bun-darwin-arm64",
  "x86_64-apple-darwin": "bun-darwin-x64",
};
const target = process.argv[2];
const bunTarget = targets[target];
if (!bunTarget) {
  throw new Error(`Expected one of: ${Object.keys(targets).join(", ")}`);
}

function run(command, args) {
  const result = spawnSync(command, args, { cwd: root, stdio: "inherit" });
  if (result.status !== 0)
    throw new Error(`${command} failed: ${result.error ?? result.signal ?? result.status}`);
}

run("pnpm", ["--filter", "@co-canvas/web", "build"]);
run("node", ["apps/hub-cli/scripts/build-binary.mjs", bunTarget]);
run("node", ["apps/mcp-bridge/scripts/build-binary.mjs", bunTarget]);
run("cargo", [
  "build",
  "--release",
  "--locked",
  "--manifest-path",
  "desktop/runtime/Cargo.toml",
  "--target-dir",
  "desktop/runtime/target",
  "--target",
  target,
]);

const resources = join(root, "apps/tauri/resources");
const bin = join(resources, "bin");
mkdirSync(bin, { recursive: true });
for (const [source, name] of [
  [`desktop/runtime/target/${target}/release/co-canvas-runtime`, "co-canvas-runtime"],
  [`apps/hub-cli/binaries/co-canvas-hub-${bunTarget}`, "co-canvas-hub"],
  [`apps/mcp-bridge/binaries/co-canvas-mcp-${bunTarget}`, "co-canvas-mcp"],
])
  copyFileSync(join(root, source), join(bin, name));

const { identifier } = JSON.parse(readFileSync(join(root, "apps/tauri/tauri.conf.json"), "utf8"));
const { version } = JSON.parse(readFileSync(join(root, "apps/cli/package.json"), "utf8"));
writeFileSync(
  join(resources, "installation.json"),
  `${JSON.stringify({ app_id: identifier, version, ui: "tauri", ipc_major: 1, api_min: 1, api_max: 1, schema_version: 1 })}\n`,
);
