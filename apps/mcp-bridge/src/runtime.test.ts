import { mkdtemp, rm } from "node:fs/promises";
import { createServer, type Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, expect, it } from "vitest";
import { connectRuntime } from "./runtime.ts";

const directories: string[] = [];
const servers: Server[] = [];
const sockets: Socket[] = [];
const identity = {
  installation: "/Applications/Co-canvas.app/Contents/Resources/bin/co-canvas-runtime",
  version: "0.4.0",
  digest: "a".repeat(64),
};

afterEach(async () => {
  for (const socket of sockets.splice(0)) socket.destroy();
  for (const server of servers.splice(0))
    await new Promise<void>((resolve) => server.close(() => resolve()));
  for (const directory of directories.splice(0))
    await rm(directory, { recursive: true, force: true });
});

it("holds a bridge lease and never reacquires after the runtime closes", async () => {
  const directory = await mkdtemp(join(tmpdir(), "co-canvas-runtime-"));
  directories.push(directory);
  let starts = 0;
  let request = "";
  let version = identity.version;
  let digest = identity.digest;
  const server = createServer((socket) => {
    sockets.push(socket);
    socket.once("data", (data) => {
      request = data.toString();
      socket.write(
        `${JSON.stringify({ ok: true, url: "http://127.0.0.1:4321", app_id: "dev.cocanvas.app", protocol: 1, installation: identity.installation, version, digest })}\n`,
      );
    });
  });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(join(directory, "runtime.sock"), resolve));
  const lease = await connectRuntime(
    directory,
    () => {
      starts++;
    },
    identity,
  );
  expect(JSON.parse(request)).toEqual({ op: "acquire", kind: "bridge", protocol: 1, ...identity });
  expect(await lease.acquire()).toEqual({ url: "http://127.0.0.1:4321", port: 4321 });
  const closed = new Promise<void>((resolve) => sockets[0]?.once("close", resolve));
  sockets[0]?.destroy();
  await closed;
  await expect
    .poll(async () => {
      try {
        await lease.acquire();
        return false;
      } catch {
        return true;
      }
    })
    .toBe(true);
  await expect(lease.acquire()).rejects.toThrow("start a new MCP session");
  expect(starts).toBe(0);
  const nextLease = await connectRuntime(
    directory,
    () => {
      starts++;
    },
    identity,
  );
  expect(await nextLease.acquire()).toEqual({ url: "http://127.0.0.1:4321", port: 4321 });
  expect(starts).toBe(0);
  version = "other";
  await expect(
    connectRuntime(
      directory,
      () => {
        starts++;
      },
      identity,
    ),
  ).rejects.toThrow("incompatible co-canvas runtime");
  version = identity.version;
  digest = "b".repeat(64);
  await expect(
    connectRuntime(
      directory,
      () => {
        starts++;
      },
      identity,
    ),
  ).rejects.toThrow("incompatible co-canvas runtime");
  expect(starts).toBe(0);
});

it.each(["closed", "stopping"])(
  "retries a %s runtime only before obtaining its lease",
  async (state) => {
    const directory = await mkdtemp(join(tmpdir(), "co-canvas-runtime-"));
    directories.push(directory);
    let attempts = 0;
    const server = createServer((socket) => {
      sockets.push(socket);
      socket.once("data", () => {
        attempts++;
        if (attempts === 1) {
          if (state === "stopping") {
            socket.write(
              `${JSON.stringify({ ok: false, error: "runtime stopping", app_id: "dev.cocanvas.app", protocol: 1, ...identity })}\n`,
            );
          }
          socket.end();
          return;
        }
        socket.write(
          `${JSON.stringify({ ok: true, url: "http://127.0.0.1:4321", app_id: "dev.cocanvas.app", protocol: 1, ...identity })}\n`,
        );
      });
    });
    servers.push(server);
    await new Promise<void>((resolve) => server.listen(join(directory, "runtime.sock"), resolve));
    const lease = await connectRuntime(
      directory,
      () => {
        throw new Error("unexpected restart");
      },
      identity,
    );
    expect(await lease.acquire()).toEqual({ url: "http://127.0.0.1:4321", port: 4321 });
    expect(attempts).toBe(2);
  },
);
