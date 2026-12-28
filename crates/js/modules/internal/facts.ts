// The facts of `ctx.addListener`: one watch of the host for each listener of a fact of the host. The host sends nothing
// while no such listener exists.

import { failureOf } from "yuke:internal/failure";
import { clientSessions, type Fact, factsListen, notify, serverSessions } from "yuke:internal/native";
import type { Part } from "yuke:internal/sessions";
import { frozen } from "yuke:internal/values";
import type { HostEvents } from "yuke:plugins";

type Event = keyof HostEvents;

/** The event that starts in this runtime. Its listeners need no watch of the host. */
const LOCAL: Event = "theme.changed";

interface Listener {
  readonly plugin: string;
  readonly event: Event;
  readonly signal: AbortSignal;
  readonly call: (data: never) => void;
}

/** The listeners by watch key, in order of addition. A fact of a removed watch finds none. */
const listeners = new Map<number, Listener>();
let lastKey = 0;
let listening = false;

/** Give `data` to `listener`. A throw gives a notice of its plugin, and the listener stays. */
function call(listener: Listener, data: unknown): void {
  try {
    listener.call(data as never);
  } catch (error) {
    notify(listener.plugin, "error", `A listener of ${listener.event} failed: ${failureOf(error)}`, undefined);
  }
}

/** Give `fact` to the listener of the watch `key`, if it still exists. */
function deliver(key: number, fact: Fact): void {
  const listener = listeners.get(key);
  if (listener !== undefined) call(listener, frozen(fact.data));
}

/**
 * Give `data` to the listeners of `event`, for a fact that starts in this runtime and not in the host. The abort of a
 * plugin can cause the fact, so a listener of that plugin gets nothing.
 */
export function announce<K extends Event>(event: K, data: HostEvents[K]): void {
  const shown = frozen(data);
  for (const [key, listener] of [...listeners]) {
    // A listener that an earlier one removed gets nothing more.
    if (listener.event === event && listeners.has(key) && !listener.signal.aborted) call(listener, shown);
  }
}

/** Add `listener` of the part `part` of the plugin `plugin` for `event`, until the remover runs or `signal` aborts. */
export function addListener<K extends Event>(
  part: Part,
  plugin: string,
  signal: AbortSignal,
  event: K,
  listener: (data: HostEvents[K]) => void,
): () => void {
  if (signal.aborted) return () => {};
  const natives = part === "server" ? serverSessions : clientSessions;
  lastKey += 1;
  const key = lastKey;
  listeners.set(key, { plugin, event, signal, call: listener as (data: never) => void });
  if (event !== LOCAL) {
    if (!listening) {
      factsListen(deliver);
      listening = true;
    }
    // The watch gives the open sessions as `session.opened` facts, so a late listener sees them.
    natives.factsWatch(key, event);
  }
  const stop = (): void => {
    signal.removeEventListener("abort", stop);
    if (listeners.delete(key) && event !== LOCAL) natives.factsRelease(key);
  };
  signal.addEventListener("abort", stop, { once: true });
  return stop;
}
