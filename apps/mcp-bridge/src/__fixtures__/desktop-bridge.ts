import { runBridge } from "../run.ts";
import { lazyRuntime } from "../runtime.ts";

const { TEST_RUNTIME_DIR, TEST_OPENER } = process.env;
if (!TEST_RUNTIME_DIR || !TEST_OPENER) throw new Error("missing test runtime or opener");

const runtime = lazyRuntime(
  TEST_RUNTIME_DIR,
  () => {
    throw new Error("unexpected runtime launch");
  },
  { installation: "/runtime", version: "test", digest: "test" },
);
await runBridge(
  runtime.acquire,
  {
    executable: process.execPath,
    args: [TEST_OPENER],
  },
  runtime.stopped,
  true,
);
