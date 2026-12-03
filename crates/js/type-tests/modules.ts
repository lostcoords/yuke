// Type checks that each runtime module of yuke matches its declaration. kvik checks its own modules.
// `tsc -p crates/js/tsconfig.json` runs them; nothing executes this file.

import type * as Ai from "../modules/runtime/ai.ts";
import type * as Chat from "../modules/runtime/chat.ts";
import type * as Test from "../modules/runtime/test.ts";
import type * as Transcript from "../modules/runtime/transcript.ts";
import type * as Tui from "../modules/runtime/tui.ts";
import { check } from "./equal.ts";

/** `true` when the runtime module has exactly the declared names, and each one fits its declared type. */
type Conforms<Runtime, Declared> = [keyof Runtime] extends [keyof Declared]
  ? [keyof Declared] extends [keyof Runtime]
    ? Runtime extends Declared
      ? true
      : false
    : false
  : false;

check<Conforms<typeof Ai, typeof import("yuke:ai")>>();
check<Conforms<typeof Chat, typeof import("yuke:chat")>>();
check<Conforms<typeof Test, typeof import("yuke:test")>>();
check<Conforms<typeof Transcript, typeof import("yuke:transcript")>>();
check<Conforms<typeof Tui, typeof import("yuke:tui")>>();
