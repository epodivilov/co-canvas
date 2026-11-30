import { afterEach, expect, it, vi } from "vitest";
import { writeUpdate } from "y-protocols/sync";
import * as Y from "yjs";
import { createHub } from "./index.ts";
import { createDataDirPool, logBoard, openRawClient, readLog, syncFrame } from "./test-helpers.ts";

const gate = vi.hoisted(() => {
  let release!: () => void;
  let entered!: () => void;
  return {
    blocked: new Promise<void>((resolve) => {
      release = resolve;
    }),
    entered: new Promise<void>((resolve) => {
      entered = resolve;
    }),
    release: () => release(),
    markEntered: () => entered(),
  };
});

vi.mock("./room-log.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./room-log.ts")>();
  return {
    ...actual,
    async loadRoomLog(...args: Parameters<typeof actual.loadRoomLog>) {
      gate.markEntered();
      await gate.blocked;
      return actual.loadRoomLog(...args);
    },
  };
});

const directories = createDataDirPool();
afterEach(async () => {
  gate.release();
  await directories.removeAll();
});

it("flushes frames received while a room loads before Quit completes", async () => {
  const dataDir = await directories.create();
  const hub = createHub({ port: 0, dataDir });
  const url = await hub.start();
  const peer = await openRawClient(url, "/sync/alpha");
  await gate.entered;
  const doc = new Y.Doc();
  doc.getMap("board").set("shape", "rect");
  peer.send(syncFrame((encoder) => writeUpdate(encoder, Y.encodeStateAsUpdate(doc))));
  await new Promise((resolve) => setTimeout(resolve, 30));
  const stopping = hub.stop();
  gate.release();
  await stopping;
  expect(logBoard(await readLog(dataDir, "alpha"))).toEqual({ shape: "rect" });
  doc.destroy();
  peer.close();
});
