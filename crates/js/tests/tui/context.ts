import type { Frozen, HostEvents, ServiceOf, Services, TuiContext } from "yuke:plugins";
import type { LoginOutcome } from "yuke:protocol";
import { type FrameTest, folder } from "yuke:test";
import type { Tui } from "yuke:tui";

/**
 * The context of a bundled plugin with the surface `tui` and fake services, for a test that needs a fault that a real host cannot give. A test
 * on a real host uses `createHost` with a frame instead. Each notice is `level text`. `fact` sends an event to the
 * listeners of the plugin.
 */
export function fakeContext<O = Record<string, never>>(fake: {
  readonly name: string;
  readonly tui: Tui;
  readonly services?: { readonly [K in keyof Services]?: unknown };
  readonly signal?: AbortSignal;
  readonly options?: O;
  readonly dataDir?: string;
}) {
  const notices: string[] = [];
  const provided = new Map<string, unknown>();
  const listeners = new Map<string, Set<(data: never) => void>>();
  const ctx: TuiContext<O> = {
    name: fake.name,
    dataDir: fake.dataDir ?? folder(),
    options: (fake.options ?? {}) as Frozen<O>,
    signal: fake.signal ?? new AbortController().signal,
    provide: (name, value) => {
      provided.set(name, value);
    },
    get: <K extends keyof Services & string>(name: K) => fake.services?.[name] as ServiceOf<K>,
    notify: (level, text) => {
      notices.push(`${level} ${text}`);
    },
    tui: fake.tui,
    server: {
      request: () => Promise.reject(new Error("the test has no server part")),
      state: () => undefined,
      addStateListener: () => () => {},
    },
    addListener: <K extends keyof HostEvents>(event: K, listener: (data: HostEvents[K]) => void) => {
      const added = listeners.get(event) ?? new Set();
      listeners.set(event, added.add(listener));
      return () => {
        added.delete(listener);
      };
    },
  };
  /** Send the event `event` with `data` to the listeners of the plugin. */
  const fact = (event: string, data: unknown): void => {
    for (const listener of listeners.get(event) ?? []) listener(data as never);
  };
  return { ctx, notices, provided, fact };
}

/** The row of `frame` that holds `text`. */
export function rowWith(frame: FrameTest, text: string): string | undefined {
  return frame.rows().find((row) => row.includes(text));
}

/**
 * The state of the fake logins of a test: each call, the signal of each login, a refusal, and a start that fails.
 * `end` ends the last login, and the abort of a login signal ends it as `cancelled`.
 */
export function fakeLoginFlow() {
  const calls: string[] = [];
  const signals: AbortSignal[] = [];
  let refusal: string | undefined;
  let startFailure: string | undefined;
  let end: (outcome: LoginOutcome) => void = () => {};
  return {
    calls,
    signals,
    /** Throws the refusal, when a test set one. */
    checkRefusal: (): void => {
      if (refusal !== undefined) throw new Error(refusal);
    },
    refuseWith: (text: string | undefined) => {
      refusal = text;
    },
    failStartWith: (text: string) => {
      startFailure = text;
    },
    end: (outcome: LoginOutcome) => end(outcome),
    /** Record `call` and start a login. It gives the `waitForEnd` of the login. */
    start: async (call: string, signal: AbortSignal | undefined): Promise<() => Promise<LoginOutcome>> => {
      calls.push(call);
      if (startFailure !== undefined) throw new Error(startFailure);
      if (signal === undefined) throw new Error("the plugin starts a login without a signal");
      signals.push(signal);
      const ended = new Promise<LoginOutcome>((resolve) => {
        end = resolve;
        signal.addEventListener("abort", () => resolve({ kind: "cancelled" }));
      });
      return () => ended;
    },
  };
}
