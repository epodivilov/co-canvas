import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { readFile, realpath } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { runBridge } from "./run.ts";
import { connectRuntime } from "./runtime.ts";

const directory = join(homedir(), "Library", "Application Support", "dev.cocanvas.app", "runtime");
const bin = dirname(process.execPath);
declare const __CO_CANVAS_VERSION__: string;
try {
  const installation = await realpath(join(bin, "co-canvas-runtime"));
  const digest = createHash("sha256")
    .update(await readFile(installation))
    .digest("hex");
  const lease = await connectRuntime(
    directory,
    () => {
      const child = spawn(
        join(bin, "co-canvas-runtime"),
        ["--directory", directory, "--hub", join(bin, "co-canvas-hub")],
        { detached: true, stdio: "ignore" },
      );
      child.on("error", (error) => process.stderr.write(`co-canvas runtime: ${error.message}\n`));
      child.unref();
    },
    { installation, version: __CO_CANVAS_VERSION__, digest },
  );
  await runBridge(
    lease.acquire,
    {
      executable: "/usr/bin/open",
      args: ["-n", "-a", join(bin, "../../.."), "--args"],
    },
    lease.stopped,
  );
} catch (error) {
  process.stderr.write(`co-canvas mcp: ${String(error)}\n`);
  process.exitCode = 1;
}
