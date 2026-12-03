// Type checks that each runtime module of kvik matches its declaration, and that each web class matches its global.
// `tsc -p crates/kvik/tsconfig.json` runs them; nothing executes this file.

import type * as Encoding from "../modules/internal/encoding.ts";
import type * as Events from "../modules/internal/events.ts";
import type * as Fetch from "../modules/internal/fetch.ts";
import type * as HeadersModule from "../modules/internal/headers.ts";
import type * as Streams from "../modules/internal/streams.ts";
import type * as Url from "../modules/internal/url.ts";
import type * as Fs from "../modules/runtime/fs.ts";
import type * as Net from "../modules/runtime/net.ts";
import type * as Process from "../modules/runtime/process.ts";
import type { Conforms } from "./conforms.ts";
import { check } from "./equal.ts";

check<Conforms<typeof Fs, typeof import("kvik:fs")>>();
check<Conforms<typeof Net, typeof import("kvik:net")>>();
check<Conforms<typeof Process, typeof import("kvik:process")>>();

// The classes that `kvik:internal/web` and `kvik:internal/web-fetch` install fit the global declarations of the authors, in this order.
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
