import { createConnection, type Socket } from "node:net";
import { join } from "node:path";
import type { HubInfo } from "@co-canvas/hub-client";
import { z } from "zod";

export function lazyRuntime(
  directory: string,
  start: () => void,
  identity: { installation: string; version: string; digest: string },
): { acquire: () => Promise<HubInfo>; stopped: Promise<void> } {
  let pending: ReturnType<typeof connectRuntime> | undefined;
  let signalStopped!: () => void;
  const stopped = new Promise<void>((resolve) => {
    signalStopped = resolve;
  });
  return {
    stopped,
    async acquire() {
      if (pending === undefined) {
        pending = connectRuntime(directory, start, identity).then(
          (lease) => {
            void lease.stopped.then(signalStopped);
            return lease;
          },
          (error: unknown) => {
            pending = undefined;
            throw error;
          },
        );
      }
      return (await pending).acquire();
    },
  };
}

export async function connectRuntime(
  directory: string,
  start: () => void,
  identity: { installation: string; version: string; digest: string },
): Promise<{ acquire: () => Promise<HubInfo>; stopped: Promise<void> }> {
  const deadline = Date.now() + 10_000;
  for (;;) {
    try {
      return await connectRuntimeOnce(directory, start, identity);
    } catch (error) {
      if (!(error instanceof RuntimeStopping) || Date.now() >= deadline) throw error;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  }
}

class RuntimeStopping extends Error {}

async function connectRuntimeOnce(
  directory: string,
  start: () => void,
  identity: { installation: string; version: string; digest: string },
): Promise<{ acquire: () => Promise<HubInfo>; stopped: Promise<void> }> {
  const path = join(directory, "runtime.sock");
  let socket: Socket;
  try {
    socket = await connect(path);
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code !== "ENOENT" && code !== "ECONNREFUSED") throw error;
    start();
    const deadline = Date.now() + 10_000;
    for (;;) {
      await new Promise((resolve) => setTimeout(resolve, 50));
      try {
        socket = await connect(path);
        break;
      } catch (retryError) {
        const retryCode = (retryError as NodeJS.ErrnoException).code;
        if ((retryCode !== "ENOENT" && retryCode !== "ECONNREFUSED") || Date.now() >= deadline) {
          throw retryError;
        }
      }
    }
  }

  let closed = false;
  const stopped = new Promise<void>((resolve) => socket.once("close", resolve));
  socket.on("close", () => {
    closed = true;
  });
  socket.on("error", () => {
    closed = true;
  });
  const response = await new Promise<string>((resolve, reject) => {
    let buffer = "";
    const timer = setTimeout(() => {
      socket.destroy();
      reject(new Error("runtime did not answer acquisition"));
    }, 30_000);
    const onData = (data: Buffer): void => {
      buffer += data.toString();
      const end = buffer.indexOf("\n");
      if (end >= 0) {
        clearTimeout(timer);
        socket.off("data", onData);
        resolve(buffer.slice(0, end));
      }
    };
    socket.on("data", onData);
    socket.once("error", (error) => {
      clearTimeout(timer);
      const code = (error as NodeJS.ErrnoException).code;
      reject(
        code === "ECONNRESET" || code === "EPIPE" ? new RuntimeStopping(error.message) : error,
      );
    });
    socket.once("end", () => {
      clearTimeout(timer);
      reject(new RuntimeStopping("runtime closed during acquisition"));
    });
    socket.write(
      `${JSON.stringify({ op: "acquire", kind: "bridge", protocol: 1, ...identity })}\n`,
    );
  });
  let reply: {
    ok: boolean;
    url?: string | undefined;
    error?: string | undefined;
    app_id: string;
    protocol: number;
    installation: string;
    version: string;
    digest: string;
  };
  try {
    reply = z
      .object({
        ok: z.boolean(),
        url: z.string().optional(),
        error: z.string().optional(),
        app_id: z.string(),
        protocol: z.number(),
        installation: z.string(),
        version: z.string(),
        digest: z.string(),
      })
      .parse(JSON.parse(response));
  } catch (error) {
    socket.destroy();
    throw new Error("incompatible co-canvas runtime; close co-canvas and retry", { cause: error });
  }
  if (
    reply.app_id !== "dev.cocanvas.app" ||
    reply.protocol !== 1 ||
    reply.installation !== identity.installation ||
    reply.version !== identity.version ||
    reply.digest !== identity.digest
  ) {
    socket.destroy();
    throw new Error("incompatible co-canvas runtime; close co-canvas and retry");
  }
  if (!reply.ok || !reply.url) {
    socket.destroy();
    if (reply.error === "runtime stopping") throw new RuntimeStopping(reply.error);
    throw new Error(reply.error ?? "runtime returned no hub URL");
  }
  let url: URL;
  try {
    url = new URL(reply.url);
  } catch (error) {
    socket.destroy();
    throw error;
  }
  if (url.protocol !== "http:" || url.hostname !== "127.0.0.1" || !url.port) {
    socket.destroy();
    throw new Error("runtime returned an invalid hub URL");
  }
  const info = { url: url.origin, port: Number(url.port) };
  return {
    stopped,
    async acquire() {
      if (closed || socket.destroyed)
        throw new Error("co-canvas runtime stopped; start a new MCP session");
      return info;
    },
  };
}

function connect(path: string): Promise<Socket> {
  return new Promise((resolve, reject) => {
    const socket = createConnection(path);
    socket.once("connect", () => resolve(socket));
    socket.once("error", reject);
  });
}
