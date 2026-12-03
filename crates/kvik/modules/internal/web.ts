import { console } from "kvik:internal/console";
import * as encoding from "kvik:internal/encoding";
import * as events from "kvik:internal/events";
import * as streams from "kvik:internal/streams";
import * as url from "kvik:internal/url";

const classes = {
  AbortController: events.AbortController,
  AbortSignal: events.AbortSignal,
  CustomEvent: events.CustomEvent,
  Event: events.Event,
  EventTarget: events.EventTarget,
  ReadableStream: streams.ReadableStream,
  ReadableStreamDefaultController: streams.ReadableStreamDefaultController,
  ReadableStreamDefaultReader: streams.ReadableStreamDefaultReader,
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

const objects = { console, performance } satisfies {
  console: typeof globalThis.console;
  performance: typeof globalThis.performance;
};

/**
 * Install each value of `values` as a global, as Web IDL does: a property that a script can replace, so writable,
 * configurable, and not enumerable.
 *
 * @param values The globals by name.
 */
export function define(values: Readonly<Record<string, unknown>>): void {
  for (const [name, value] of Object.entries(values)) {
    Object.defineProperty(globalThis, name, { value, writable: true, enumerable: false, configurable: true });
  }
}

define({ ...classes, ...objects });
