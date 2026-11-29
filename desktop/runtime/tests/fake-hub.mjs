#!/usr/bin/env node
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";

const data = process.argv[process.argv.indexOf("--data-dir") + 1];
mkdirSync(data, { recursive: true });
const server = createServer((_, response) => {
  response.setHeader("content-type", "application/json");
  response.end(JSON.stringify({ service: "co-canvas-hub", protocol: 1 }));
});
server.listen(4321, "127.0.0.1", () => {
  writeFileSync(
    join(data, "hub.lock"),
    JSON.stringify({ pid: process.pid, port: 4321, protocol: 1 }),
  );
});
function stop() {
  server.close(() => {
    rmSync(join(data, "hub.lock"), { force: true });
    process.exit(0);
  });
}
process.on("SIGTERM", stop);
if (process.env.CO_CANVAS_MANAGED_PARENT === "1") process.stdin.resume().on("end", stop);
