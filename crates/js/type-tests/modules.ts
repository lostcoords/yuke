// Type checks that each runtime module matches its declaration, and that each web class matches its global.
// `tsc -p crates/js/tsconfig.json` runs them; nothing executes this file.

import type * as Encoding from "../modules/internal/encoding.ts";
import type * as Events from "../modules/internal/events.ts";
import type * as Fetch from "../modules/internal/fetch.ts";
import type * as HeadersModule from "../modules/internal/headers.ts";
import type * as Streams from "../modules/internal/streams.ts";
import type * as Url from "../modules/internal/url.ts";
import type * as Ai from "../modules/runtime/ai.ts";
import type * as Chat from "../modules/runtime/chat.ts";
import type * as Fs from "../modules/runtime/fs.ts";
import type * as Net from "../modules/runtime/net.ts";
import type * as Process from "../modules/runtime/process.ts";
import type * as Test from "../modules/runtime/test.ts";
import type * as Transcript from "../modules/runtime/transcript.ts";
import type * as Tui from "../modules/runtime/tui.ts";

/** A call that compiles only for `true`. */
declare function check<T extends true>(): void;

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
check<Conforms<typeof Fs, typeof import("yuke:fs")>>();
check<Conforms<typeof Net, typeof import("yuke:net")>>();
check<Conforms<typeof Process, typeof import("yuke:process")>>();
check<Conforms<typeof Test, typeof import("yuke:test")>>();
check<Conforms<typeof Transcript, typeof import("yuke:transcript")>>();
check<Conforms<typeof Tui, typeof import("yuke:tui")>>();

// The classes that `yuke:internal/web` installs fit the global declarations of the authors, in this order.
check<
  [
    typeof Events.AbortController,
    typeof Events.AbortSignal,
    typeof Events.CustomEvent,
    typeof Events.Event,
    typeof Events.EventTarget,
    typeof HeadersModule.Headers,
    typeof Streams.ReadableStream,
    typeof Streams.ReadableStreamDefaultController,
    typeof Streams.ReadableStreamDefaultReader,
    typeof Fetch.Request,
    typeof Fetch.Response,
    typeof Encoding.TextDecoder,
    typeof Encoding.TextEncoder,
    typeof Url.URL,
    typeof Url.URLSearchParams,
  ] extends [
    typeof AbortController,
    typeof AbortSignal,
    typeof CustomEvent,
    typeof Event,
    typeof EventTarget,
    typeof Headers,
    typeof ReadableStream,
    typeof ReadableStreamDefaultController,
    typeof ReadableStreamDefaultReader,
    typeof Request,
    typeof Response,
    typeof TextDecoder,
    typeof TextEncoder,
    typeof URL,
    typeof URLSearchParams,
  ]
    ? true
    : false
>();
