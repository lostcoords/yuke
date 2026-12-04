// The text of a plugin fault.

import { failureOf } from "kvik:internal/failure";
import { assert, assertEquals, assertThrows, test } from "yuke:test";

// `Headers` throws in `kvik:internal/headers`, and `yuke:test` calls the test, so the stack has frames of both hosts.
test("a fault keeps the frames of the plugin and drops the frames of the built-in modules", () => {
  const error = assertThrows(() => new Headers([["bad name", "x"]]));

  const lines = failureOf(error).split("\n");

  assertEquals(lines[0], String(error));
  const frames = lines.slice(1);
  assert(frames.length > 0, "no frame of the test file is left");
  for (const frame of frames) assert(frame.includes("/engine/failure.test.ts"), frame);
});
