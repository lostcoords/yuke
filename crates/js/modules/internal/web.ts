import { console } from "yuke:internal/console";
import * as encoding from "yuke:internal/encoding";
import * as events from "yuke:internal/events";
import * as fetch from "yuke:internal/fetch";
import * as headers from "yuke:internal/headers";
import * as streams from "yuke:internal/streams";
import * as url from "yuke:internal/url";

const classes = {
  AbortController: events.AbortController,
  AbortSignal: events.AbortSignal,
  CustomEvent: events.CustomEvent,
  Event: events.Event,
  EventTarget: events.EventTarget,
  Headers: headers.Headers,
  ReadableStream: streams.ReadableStream,
  ReadableStreamDefaultController: streams.ReadableStreamDefaultController,
  ReadableStreamDefaultReader: streams.ReadableStreamDefaultReader,
  Request: fetch.Request,
  Response: fetch.Response,
  TextDecoder: encoding.TextDecoder,
  TextEncoder: encoding.TextEncoder,
  URL: url.URL,
  URLSearchParams: url.URLSearchParams,
};

// The engine gives a monotonic `now`, and the web needs `timeOrigin` as epoch time, so this object adapts the clock.
const engineNow = globalThis.performance.now.bind(globalThis.performance);
const timeOrigin = Date.now() - engineNow();
const performance: typeof globalThis.performance = Object.freeze({
  timeOrigin,
  now: (): number => engineNow(),
  toJSON: () => ({ timeOrigin }),
});

const objects = { console, fetch: fetch.fetch, performance } satisfies {
  console: typeof globalThis.console;
  fetch: typeof globalThis.fetch;
  performance: typeof globalThis.performance;
};

// Web IDL gives each global a property that a script can replace: writable, configurable, and not enumerable.
for (const [name, value] of Object.entries({ ...classes, ...objects })) {
  Object.defineProperty(globalThis, name, { value, writable: true, enumerable: false, configurable: true });
}
