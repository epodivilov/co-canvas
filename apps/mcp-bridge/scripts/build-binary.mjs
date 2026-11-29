import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const { version } = JSON.parse(readFileSync(join(root, "../cli/package.json"), "utf8"));
const targets = process.argv.slice(2).filter((argument) => argument !== "--");
if (targets.length === 0) targets.push("");
mkdirSync(join(root, "binaries"), { recursive: true });
for (const target of targets) {
  const output = join(root, "binaries", `co-canvas-mcp${target ? `-${target}` : ""}`);
  const args = [
    "build",
    "--compile",
    "src/desktop.ts",
    "--outfile",
    output,
    "--define",
    `__CO_CANVAS_VERSION__=${JSON.stringify(version)}`,
  ];
  if (target) args.push(`--target=${target}`);
  const result = spawnSync("bun", args, { cwd: root, stdio: "inherit" });
  if (result.status !== 0) {
    if (result.error) process.stderr.write(`co-canvas MCP build: ${result.error.message}\n`);
    process.exit(result.status ?? 1);
  }
}
