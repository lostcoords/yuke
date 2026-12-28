import { checkArguments } from "yuke:internal/arguments";
import { endsInTime, STOPPED } from "yuke:internal/closing";
import { hostSignal } from "yuke:internal/events";
import { addListener } from "yuke:internal/facts";
import { failureOf } from "yuke:internal/failure";
import { addSessionExport, setProcessHandler } from "yuke:internal/hooks";
import { emit, notify } from "yuke:internal/native";
import { catalogOf, serverOf, sessionsOf } from "yuke:internal/sessions";
import { surfaceOf } from "yuke:internal/tui/host";
import { frozen } from "yuke:internal/values";
import type {
  Cleanup,
  HostEvents,
  PluginContext,
  PluginSession,
  RequestHandler,
  ServerApply,
  ServiceOf,
  Services,
  Sessions,
  TuiApply,
} from "yuke:plugins";
import type { NoticeLevel } from "yuke:protocol";
import type { ObjectSchema } from "yuke:tools";

/** One plugin as the host gives it. The host checked the manifest, the order, and the providers before any plugin code. */
interface PluginSpec {
  readonly name: string;
  readonly part: Part;
  /** No other part takes the options. */
  readonly takesOptions: boolean;
  readonly dataDir: string;
  /** The options of `config.json`, or of `createHost` in a test. They are `{}` when none come. */
  readonly options: Readonly<Record<string, unknown>>;
  /** The absolute path or the `yuke:` name of the entry module, or `undefined` for a plugin without code. */
  readonly entry: string | undefined;
  /** The exports are the ones that `give` keeps for this name, not the ones of an entry module. */
  readonly given: boolean;
  /** The services of `provides` of the manifest. The host checked that none of them is a service of yuke. */
  readonly provides: readonly string[];
}

/** A part of a plugin. */
type Part = "server" | "tui";

/** The type of the options in the loader. */
export type Options = Readonly<Record<string, unknown>>;

/**
 * Check the options `given` against `schema`, the `optionsSchema` export, and return them frozen. A part without a schema
 * gets no options. They are an error when no other part can take them.
 */
function optionsOf(given: Options, schema: ObjectSchema | undefined, takesOptions: boolean): Options {
  if (schema === undefined) {
    if (takesOptions && Object.keys(given).length > 0) {
      throw new TypeError("the plugin gets options, and it exports no optionsSchema");
    }
    return Object.freeze({});
  }
  try {
    return frozen(checkArguments(schema, given));
  } catch (error) {
    // The check throws an `Error` whose message says what to change.
    throw new TypeError(`the options of the plugin: ${(error as Error).message}`);
  }
}

/** The services of the loaded plugins in each part. A service enters only after its provider's `apply` succeeds. */
const services: { readonly [K in Part]: Map<string, unknown> } = { server: new Map(), tui: new Map() };

/** Each loaded plugin, in load order: the abort of its signal and the cleanup of its `apply`. */
const loaded: {
  readonly plugin: string;
  readonly abort: (reason: string) => void;
  readonly cleanup: Cleanup | undefined;
}[] = [];

/** The exports of each part that a test host gives as values. */
type GivenParts = { readonly [K in Part]?: object | undefined };

/** The parts that a test host gives. The key is the name of the plugin. */
const given = new Map<string, GivenParts>();

/** Keep `parts` as the exports of the plugin `name`. A later `load` uses them when its spec has `given` set to true. */
export function give(name: string, parts: GivenParts): void {
  given.set(name, parts);
}

/**
 * Load the plugin `spec`: import its entry and await `apply(ctx)`. A failure aborts the signal of
 * the plugin and throws. Only a loaded plugin runs `session`. Tell whether the part exports an `optionsSchema`.
 */
export async function load(spec: PluginSpec): Promise<boolean> {
  const { signal, abort } = hostSignal();
  const pending = new Map<string, unknown>();
  let sessions: Sessions | undefined;
  let cleanup: Cleanup | undefined;
  try {
    // Each source waits one step, as an entry import does, so a failure of the load rejects after the caller waits.
    const source = await (spec.given
      ? given.get(spec.name)?.[spec.part]
      : spec.entry === undefined
        ? undefined
        : import(spec.entry));
    const { apply, session, optionsSchema } = (source ?? {}) as {
      readonly apply?: ServerApply<Options> | TuiApply<Options>;
      readonly session?: PluginSession<Options>;
      readonly optionsSchema?: ObjectSchema;
    };
    const options = optionsOf(spec.options, optionsSchema, spec.takesOptions);
    const shared: PluginContext<Options> = {
      name: spec.name,
      dataDir: spec.dataDir,
      options,
      signal,
      provide(name: string, value: unknown): void {
        if (!spec.provides.includes(name)) {
          throw new TypeError(`plugin ${spec.name} provides '${name}', and its manifest does not name it in provides`);
        }
        pending.set(name, value);
      },
      get<K extends keyof Services & string>(name: K): ServiceOf<K> {
        if (name === "sessions") {
          sessions ??= sessionsOf(spec.part, spec.name, signal);
          return sessions as unknown as ServiceOf<K>;
        }
        if (name === "catalog") return catalogOf(spec.part) as unknown as ServiceOf<K>;
        return services[spec.part].get(name) as ServiceOf<K>;
      },
      notify(level: NoticeLevel, text: string): void {
        notify(spec.name, level, text, undefined);
      },
      addListener<K extends keyof HostEvents>(event: K, listener: (data: HostEvents[K]) => void): () => void {
        return addListener(spec.part, spec.name, signal, event, listener);
      },
    };
    if (spec.part === "tui") {
      const start = apply as TuiApply<Options> | undefined;
      const tui = surfaceOf(spec.name, signal);
      cleanup = await start?.({ ...shared, tui, server: serverOf(spec.name, signal) });
    } else {
      const start = apply as ServerApply<Options> | undefined;
      cleanup = await start?.({
        ...shared,
        sendClientEvent(event: string, data?: unknown): void {
          emit(spec.name, event, data ?? null, undefined);
        },
        setRequestHandler(request: string, handler: RequestHandler): () => void {
          return setProcessHandler(spec.name, signal, request, handler);
        },
      });
    }
    for (const [name, value] of pending) services[spec.part].set(name, value);
    if (spec.part === "server" && session !== undefined) addSessionExport({ plugin: spec.name, session, options });
    loaded.push({ plugin: spec.name, abort, cleanup });
    return optionsSchema !== undefined;
  } catch (error) {
    abort(`Plugin ${spec.name} did not load`);
    if (cleanup !== undefined) await clean(spec.name, cleanup);
    throw error;
  }
}

/**
 * Close the loaded plugins after each session closed: abort each signal, then await the cleanup of each `apply`, newest
 * plugin first. A cleanup that fails or takes too long gives a notice, and the next cleanup still runs. A second close
 * waits for the first.
 */
export function closePlugins(): Promise<void> {
  closing ??= cleanPlugins();
  return closing;
}

let closing: Promise<void> | undefined;

async function cleanPlugins(): Promise<void> {
  const plugins = loaded.splice(0).reverse();
  for (const { plugin, abort } of plugins) {
    // A listener of the plugin can loop.
    if (await endsInTime(() => abort(`the runtime of plugin ${plugin} closed`))) continue;
    notify(plugin, "error", `The abort listener of the plugin ${STOPPED}`, undefined);
  }
  for (const { plugin, cleanup } of plugins) {
    if (cleanup === undefined || (await endsInTime(() => clean(plugin, cleanup)))) continue;
    notify(plugin, "error", `The cleanup of the plugin ${STOPPED}`, undefined);
  }
}

/** Run the cleanup of the `apply` of `plugin`. A failure is a notice. */
async function clean(plugin: string, cleanup: Cleanup): Promise<void> {
  try {
    await cleanup();
  } catch (error) {
    notify(plugin, "error", `The cleanup of the plugin failed: ${failureOf(error)}`, undefined);
  }
}
