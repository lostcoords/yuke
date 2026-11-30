// Type checks of `yuke:test`. `tsc -p crates/js/tsconfig.json` runs them; nothing executes this file.

import { assert, assertRejects, assertThrows, test } from "yuke:test";
import { check, type Equal } from "./equal.ts";

// `assert` narrows, so a test reads the fields of what `throws` and `rejects` return.
export async function narrow(): Promise<void> {
  const error = assertThrows(() => JSON.parse("{"));
  assert(error instanceof SyntaxError);
  check<Equal<typeof error, SyntaxError>>();
  const reason = await assertRejects(() => Promise.reject(new RangeError("low")));
  // @ts-expect-error: a reason is unknown until a check narrows it.
  void reason.message;
}

// @ts-expect-error: a test takes no options.
test("a name", { timeout: 1 }, () => {});
