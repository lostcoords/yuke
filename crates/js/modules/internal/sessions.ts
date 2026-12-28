// The sessions and the catalog of yuke for the plugins, `ctx.get("sessions")` and `ctx.get("catalog")`, and the
// credentials, the MCP logins, and the plugin manager for the bundled plugins `login`, `mcp`, and `plugins`.

import { underStop } from "yuke:internal/events";
import { failureOf } from "yuke:internal/failure";
import { Listeners } from "yuke:internal/listeners";
import {
  clientSessions,
  type ViewEvent as NativeViewEvent,
  notify,
  type SessionNatives,
  serverSessions,
  sessionsListen,
} from "yuke:internal/native";
import { frozen } from "yuke:internal/values";
import type {
  Catalog,
  Frozen,
  OpenOptions,
  PluginServer,
  SessionHandle,
  SessionHandleEvent,
  Sessions,
} from "yuke:plugins";
import type {
  AddPluginsParams,
  AddPluginsResult,
  CheckPluginsResult,
  FindPluginsParams,
  FindPluginsResult,
  Job,
  JobId,
  ListPluginsResult,
  LockedPlugin,
  LoginOutcome,
  McpServer,
  PluginTarget,
  SessionId,
  SessionUpdate,
  SyncPluginsResult,
} from "yuke:protocol";

/** Where the events of one view go: its snapshot once, then each update, then the close of its session. */
interface Route {
  readonly sessionId: SessionId;
  readonly event: (event: SessionHandleEvent) => void;
  /** The live state of the session, from the snapshot and each later update. */
  live: LiveState;
  readonly closed: () => void;
}

/** What a handle answers at once about its session. */
interface LiveState {
  /** Whether a background request moves a job. */
  movable: boolean;
  /** The running jobs, oldest first. */
  readonly jobs: Map<JobId, Job>;
  readonly mcpServers: Map<string, McpServer>;
}

const newState = (): LiveState => ({ movable: false, jobs: new Map(), mcpServers: new Map() });

/** Keep what `update` changes in `live`. */
function follow(live: LiveState, update: Frozen<SessionUpdate>): void {
  switch (update.kind) {
    case "background":
      live.movable = update.available;
      break;
    case "job":
      if (update.job.state === "running") live.jobs.set(update.job.id, update.job);
      else live.jobs.delete(update.job.id);
      break;
    case "mcpServer":
      live.mcpServers.set(update.name, { name: update.name, source: update.source, state: update.state });
      break;
    default:
      break;
  }
}

/** The part of a plugin: the server part reaches the app, and the terminal part is a client of the server. */
export type Part = "server" | "tui";

const nativesOf = (part: Part): SessionNatives => (part === "server" ? serverSessions : clientSessions);

/** The route of each view of this runtime, by its key. */
const routes = new Map<number, Route>();
let lastKey = 0;
let listening = false;

/** Give `event` to its view. A view that ended gets nothing. */
function deliver(key: number, event: NativeViewEvent): void {
  const route = routes.get(key);
  if (route === undefined) return;
  if (event === "closed") {
    route.closed();
    return;
  }
  // A snapshot holds the whole live state.
  if (event.kind === "snapshot") route.live = newState();
  for (const update of updatesOf(event)) follow(route.live, update);
  readStates(route.sessionId, event);
  route.event(event);
}

/** The updates that `event` holds. */
function updatesOf(event: SessionHandleEvent): readonly Frozen<SessionUpdate>[] {
  return event.kind === "snapshot" ? event.snapshot.updates : [event.update];
}

/** The states that the plugins show the clients, by session, then by plugin. It holds each session with a view. */
const states = new Map<SessionId, Map<string, unknown>>();

/** The listeners of the states of each plugin. A call names the plugin, the session, and the new state. */
const stateListeners = new Listeners<[plugin: string, sessionId: SessionId, state: unknown]>();

/** Keep the states of `event` of the session `id`, and tell the listeners of each one. */
function readStates(id: SessionId, event: SessionHandleEvent): void {
  let known = states.get(id);
  const changed = new Set<string>();
  if (event.kind === "snapshot") {
    // The snapshot holds every state, so an earlier one that it lacks has ended.
    for (const plugin of known?.keys() ?? []) changed.add(plugin);
    known = undefined;
  }
  if (known === undefined) {
    known = new Map();
    states.set(id, known);
  }
  for (const update of updatesOf(event)) {
    if (update.kind !== "extensionState") continue;
    if (update.state === undefined) known.delete(update.extension);
    else known.set(update.extension, frozen(update.state));
    changed.add(update.extension);
  }
  for (const plugin of changed) tellState(id, plugin);
}

/** Tell the listeners of `plugin` its state in the session `id`. */
function tellState(id: SessionId, plugin: string): void {
  stateListeners.call(plugin, id, states.get(id)?.get(plugin));
}

/** Drop the states of the session `id` when no view of it is left. */
function dropStates(id: SessionId): void {
  if ([...routes.values()].some((route) => route.sessionId === id)) return;
  const known = states.get(id);
  states.delete(id);
  for (const plugin of known?.keys() ?? []) tellState(id, plugin);
}

/** The server part of the plugin `plugin`, for its terminal part, until `signal` aborts. */
export function serverOf(plugin: string, signal: AbortSignal): PluginServer {
  const natives = clientSessions;
  return {
    async request(request, data, options) {
      const stop = options?.signal === undefined ? signal : AbortSignal.any([signal, options.signal]);
      const params = { extension: plugin, request, data: data ?? null };
      const target = options?.sessionId === undefined ? params : { ...params, sessionId: options.sessionId };
      return await underStop(stop, () => natives.extensionRequest(target));
    },
    state: (sessionId) => states.get(sessionId)?.get(plugin),
    addStateListener(listener) {
      const remove = stateListeners.add((changed, sessionId, state) => {
        if (changed !== plugin) return;
        try {
          listener(sessionId, state);
        } catch (error) {
          notify(plugin, "error", `A state listener failed: ${failureOf(error)}`, sessionId);
        }
      });
      signal.addEventListener("abort", remove, { once: true });
      return remove;
    },
  } satisfies PluginServer;
}

/** Open session `id` for the plugin `plugin`, whose signal also ends the handle. */
async function open(
  natives: SessionNatives,
  plugin: string,
  pluginSignal: AbortSignal,
  id: SessionId,
  options: OpenOptions,
): Promise<SessionHandle> {
  const signal = options.signal === undefined ? pluginSignal : AbortSignal.any([pluginSignal, options.signal]);
  signal.throwIfAborted();
  if (!listening) {
    sessionsListen(deliver);
    listening = true;
  }
  lastKey += 1;
  const key = lastKey;
  const ended = new AbortController();
  const end = (reason: unknown): void => {
    if (ended.signal.aborted) return;
    signal.removeEventListener("abort", stop);
    routes.delete(key);
    natives.sessionsRelease(key);
    dropStates(id);
    ended.abort(reason);
  };
  const stop = (): void => end(signal.reason);
  signal.addEventListener("abort", stop, { once: true });
  // The route comes before the open, so the snapshot finds it.
  const route: Route = {
    sessionId: id,
    event: options.onEvent,
    live: newState(),
    closed: () => end(new Error(`the session ${id} closed`)),
  };
  routes.set(key, route);
  try {
    await natives.sessionsOpen([key, id, options.tail]);
    ended.signal.throwIfAborted();
  } catch (error) {
    end(error);
    // The handle can end before the native open stores its hold.
    natives.sessionsRelease(key);
    throw error;
  }
  const live = (): void => {
    if (ended.signal.aborted) throw new Error(`the handle of the session ${id} has ended`);
  };
  const close = (): void => end(new DOMException(`the handle of the session ${id} closed`, "AbortError"));
  return {
    id,
    signal: ended.signal,
    async sendMessage(message) {
      live();
      return natives.sessionInput([id, message.content, message.modelContent]);
    },
    async notifyModel(notification) {
      live();
      return natives.sessionNotify([id, plugin, notification.display, notification.text]);
    },
    close,
    [Symbol.dispose]: close,
    cancelTurn() {
      live();
      natives.sessionCancel(id);
    },
    moveJobsToBackground() {
      live();
      natives.sessionBackground(id);
    },
    canMoveJobsToBackground() {
      live();
      return route.live.movable;
    },
    async waitForIdle() {
      live();
      await natives.sessionIdle(id);
    },
    async setSettings(settings) {
      live();
      await natives.sessionSetSettings([id, settings]);
    },
    async putBlob(bytes) {
      live();
      return await natives.sessionPutBlob(id, bytes);
    },
    async getBlob(blob) {
      live();
      return await natives.sessionGetBlob(id, blob);
    },
    async removeInput(inputId) {
      live();
      return await natives.sessionRemoveInput([id, inputId]);
    },
    async respond(interactionId, response) {
      live();
      await natives.sessionRespond([id, interactionId, response]);
    },
    jobs() {
      live();
      return [...route.live.jobs.values()];
    },
    async stopJob(jobId) {
      live();
      await natives.sessionStopJob([id, jobId]);
    },
    mcpServers() {
      live();
      return [...route.live.mcpServers.values()];
    },
  } satisfies SessionHandle;
}

/** The sessions for the part `part` of the plugin `plugin`. Its signal ends each handle that it opened. */
export function sessionsOf(part: Part, plugin: string, signal: AbortSignal): Sessions {
  const natives = nativesOf(part);
  return {
    // Each request is async, so an argument that the native refuses rejects the promise and throws at no call.
    create: async (settings, options) => await natives.sessionsCreate([settings, options?.parent]),
    fork: async (id, options) => await natives.sessionsFork([id, options?.through]),
    list: async (params) => await natives.sessionsList(params ?? {}),
    get: async (id) => await natives.sessionsGet(id),
    async rename(id, title) {
      await natives.sessionsRename([id, title]);
    },
    async remove(id) {
      await natives.sessionsRemove(id);
    },
    open: (id, options) => open(natives, plugin, signal, id, options),
    events: async (id, page) => await natives.sessionsEvents([id, page.before, page.limit]),
    async closeForAll(id) {
      await natives.sessionClose(id);
    },
  } satisfies Sessions;
}

/** The catalog of the providers and their models, for the part `part`. */
export function catalogOf(part: Part): Catalog {
  return { list: async (options) => await nativesOf(part).catalogList(options?.all === true) } satisfies Catalog;
}

/** A device login that has started. The user opens the URL and enters the code. */
export interface LoginInProgress {
  readonly verificationUrl: string;
  readonly userCode: string;
  /** Wait for the end of the login, and give its outcome. A login that has ended gives its outcome too. */
  readonly waitForEnd: () => Promise<LoginOutcome>;
}

/** The credentials of the providers, for the bundled plugin `login`, as the requests `auth/login`, `auth/setApiKey`, and `auth/logout` do. */
export interface Auth {
  /**
   * Start a device login of `provider`. A new login of the provider ends the login before it as `cancelled`.
   * `options.signal` cancels the login. The stored login stays in `auth.json` until the new login saves.
   */
  readonly login: (provider: string, options?: { readonly signal?: AbortSignal }) => Promise<LoginInProgress>;
  /** Store `apiKey` in `auth.json`. The new key replaces the stored key and wins over the variable of the provider. */
  readonly setApiKey: (provider: string, apiKey: string) => Promise<void>;
  /** Remove what yuke stored for `provider`. yuke revokes nothing at the provider. */
  readonly logout: (provider: string) => Promise<void>;
}

/** A login of an MCP server that has started. The user opens the URL, and the browser goes to a listener of yuke. */
export interface McpLoginInProgress {
  /** The page where the user approves the login. */
  readonly url: string;
  /**
   * Finish the login with the address that the browser ended on, for a browser that cannot reach the listener. It
   * rejects when the address is not the redirect of this login, and the login goes on to wait.
   */
  readonly complete: (redirectUrl: string) => Promise<void>;
  /** Wait for the end of the login, and give its outcome. A login that has ended gives its outcome too. */
  readonly waitForEnd: () => Promise<LoginOutcome>;
}

/** The logins of the MCP servers of an open session, for the bundled plugin `mcp`, as `mcp/login` and `mcp/logout` do. */
export interface McpLogins {
  /**
   * Start the login of `server`, which is in the state `needsLogin`. A new login of the same server ends the login
   * before it as `cancelled`. `options.signal` cancels the login while it waits for the redirect.
   */
  readonly login: (
    sessionId: SessionId,
    server: string,
    options?: { readonly signal?: AbortSignal },
  ) => Promise<McpLoginInProgress>;
  /** Remove the stored login of the remote `server`. A login in progress of the server ends first. */
  readonly logout: (sessionId: SessionId, server: string) => Promise<void>;
}

/**
 * The plugin manager of the profile, for the bundled plugin `plugins`. It does the work of the requests `plugin/*`. No
 * call runs plugin code, and a new commit loads at the next reload. Git asks for no password.
 */
export interface PluginManager {
  /** The plugins of `config.json` with their state on disk and their load. It uses no network. */
  readonly list: () => Promise<ListPluginsResult>;
  /**
   * Install the locked commit of each Git plugin, and lock each new one at the commit of its ref. `options.signal`
   * stops the work.
   */
  readonly sync: (options?: { readonly signal?: AbortSignal }) => Promise<SyncPluginsResult>;
  /**
   * The new commit of each installed Git plugin of `target` whose ref moved, with the log of the move. Each new commit
   * is installed, and `plugins.lock` stays as it is until `apply`. `options.signal` stops the work.
   */
  readonly check: (target: PluginTarget, options?: { readonly signal?: AbortSignal }) => Promise<CheckPluginsResult>;
  /** Write the commit of each entry of `entries` into `plugins.lock`. Each plugin must be in the lock. */
  readonly apply: (entries: readonly LockedPlugin[]) => Promise<void>;
  /** The plugins of a Git repository: each folder with a `plugin.json`. `options.signal` stops the work. */
  readonly find: (params: FindPluginsParams, options?: { readonly signal?: AbortSignal }) => Promise<FindPluginsResult>;
  /**
   * Add plugins of a Git repository to `config.json` by their names, install them, and lock them at the commit of the
   * ref. The comments of `config.json` stay. `options.signal` stops the work.
   */
  readonly add: (params: AddPluginsParams, options?: { readonly signal?: AbortSignal }) => Promise<AddPluginsResult>;
  /** Remove the plugin `name` from `config.json` and `plugins.lock`. Its install stays on disk. */
  readonly remove: (name: string) => Promise<void>;
}

/** The bundled plugins that use the logins and the plugin manager are terminal parts. */
const natives = clientSessions;

/**
 * Call `cancel` when `signal` aborts, or at once when it aborted already. Give the memoized wait for the end of the
 * login `loginId`. The ids of the logins of providers and of MCP servers come from one counter, so one wait serves both.
 */
function watchLogin(signal: AbortSignal | undefined, loginId: number, cancel: () => void): () => Promise<LoginOutcome> {
  if (signal?.aborted) cancel();
  else signal?.addEventListener("abort", cancel, { once: true });
  let end: Promise<LoginOutcome> | undefined;
  return () => {
    end ??= natives.authWaitForLogin(loginId);
    return end;
  };
}

/** The credentials of the providers. */
export const auth: Auth = {
  async login(provider, options) {
    const signal = options?.signal;
    signal?.throwIfAborted();
    const started = await natives.authLogin(provider);
    return {
      verificationUrl: started.verificationUrl,
      userCode: started.userCode,
      waitForEnd: watchLogin(signal, started.loginId, () => natives.authCancelLogin(started.loginId)),
    };
  },
  setApiKey: (provider, apiKey) => natives.authSetApiKey({ provider, apiKey }),
  logout: (provider) => natives.authLogout(provider),
} satisfies Auth;

/** The logins of the MCP servers. */
export const mcp: McpLogins = {
  async login(sessionId, server, options) {
    const signal = options?.signal;
    signal?.throwIfAborted();
    const started = await natives.mcpLogin([sessionId, server]);
    return {
      url: started.url,
      complete: (redirectUrl) => natives.mcpCompleteLogin([started.loginId, redirectUrl]),
      waitForEnd: watchLogin(signal, started.loginId, () => natives.mcpCancelLogin(started.loginId)),
    };
  },
  logout: (sessionId, server) => natives.mcpLogout([sessionId, server]),
} satisfies McpLogins;

/** The plugin manager of the profile. */
export const plugins: PluginManager = {
  list: () => natives.pluginsList(null),
  sync: (options) => underStop(options?.signal, () => natives.pluginsSync(null)),
  check: (target, options) => underStop(options?.signal, () => natives.pluginsCheck({ target })),
  async apply(entries) {
    await natives.pluginsApply({ plugins: [...entries] });
  },
  find: (params, options) => underStop(options?.signal, () => natives.pluginsFind(params)),
  add: (params, options) => underStop(options?.signal, () => natives.pluginsAdd(params)),
  async remove(name) {
    await natives.pluginsRemove({ name });
  },
} satisfies PluginManager;
