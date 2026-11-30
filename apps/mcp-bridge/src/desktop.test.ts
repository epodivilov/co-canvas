import { createServer as createHttpServer } from "node:http";
import { createServer as createSocketServer, type Socket } from "node:net";
import { fileURLToPath } from "node:url";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import { afterEach, beforeEach, expect, it } from "vitest";
import {
  createHarness,
  FIXTURE_OPENER_RECORD,
  type Harness,
  OPENER_LOG_ENV,
  waitFor,
} from "./test-helpers.ts";

let harness: Harness;
beforeEach(async () => {
  harness = await createHarness();
});
afterEach(async () => {
  await harness.cleanup();
});

it("exposes app_open before an app_only lease, then recovers after the UI opens", async () => {
  const hub = createHttpServer((_req, res) => {
    res.setHeader("content-type", "application/json");
    res.end('{"rooms":[]}');
  });
  await new Promise<void>((resolve) => hub.listen(0, "127.0.0.1", resolve));
  harness.defer(() => new Promise<void>((resolve) => hub.close(() => resolve())));
  const address = hub.address();
  if (address === null || typeof address === "string") throw new Error("missing hub address");
  let uiOpen = false;
  let acquisitions = 0;
  const sockets: Socket[] = [];
  const runtime = createSocketServer((socket) => {
    sockets.push(socket);
    socket.once("data", () => {
      acquisitions++;
      socket.write(
        `${JSON.stringify({ app_id: "dev.cocanvas.app", protocol: 1, installation: "/runtime", version: "test", digest: "test", ...(uiOpen ? { ok: true, url: `http://127.0.0.1:${address.port}` } : { ok: false, error: "Open co-canvas before connecting in app_only mode" }) })}\n`,
      );
      if (!uiOpen) socket.end();
    });
  });
  await new Promise<void>((resolve) => runtime.listen(`${harness.root}/runtime.sock`, resolve));
  harness.defer(() => {
    for (const socket of sockets) socket.destroy();
    return new Promise<void>((resolve) => runtime.close(() => resolve()));
  });
  const transport = new StdioClientTransport({
    command: process.execPath,
    args: [fileURLToPath(new URL("./__fixtures__/desktop-bridge.ts", import.meta.url))],
    env: {
      ...(process.env as Record<string, string>),
      TEST_RUNTIME_DIR: harness.root,
      TEST_OPENER: FIXTURE_OPENER_RECORD,
      [OPENER_LOG_ENV]: harness.openerLog,
    },
    stderr: "inherit",
  });
  const client = new Client({ name: "desktop-test", version: "0" });
  await client.connect(transport);
  harness.defer(() => client.close());

  expect((await client.listTools()).tools.map((tool) => tool.name)).toContain("app_open");
  expect(acquisitions).toBe(0);
  expect(await client.callTool({ name: "list_rooms" })).toMatchObject({ isError: true });
  expect(acquisitions).toBe(1);
  expect(await client.callTool({ name: "app_open" })).not.toHaveProperty("isError", true);
  await waitFor(
    async () => (await harness.openerCalls()).length === 1,
    "app opener was not called",
  );
  expect(acquisitions).toBe(1);
  uiOpen = true;
  expect(await client.callTool({ name: "list_rooms" })).toMatchObject({
    structuredContent: { rooms: [] },
  });
  expect(acquisitions).toBe(2);
  sockets.at(-1)?.destroy();
  await new Promise<void>((resolve) => (transport.onclose = resolve));
  expect(acquisitions).toBe(2);
}, 30_000);
