// The native module of yuke: Rust functions for the built-in modules of yuke (crates/js/src/native). A tuple argument
// crosses as JSON, so an `undefined` item reaches Rust as `null`, and an optional item can take `undefined`.

// The natives of yuke: the tools, the sessions, the models, the plugins, the clipboard, and the test host.
declare module "yuke:internal/native" {
  import type { Operation } from "kvik:internal/native";
  import type { Startup } from "kvik:tui";
  import type { HostEvents } from "yuke:plugins";
  import type {
    AddPluginsParams,
    AddPluginsResult,
    ApplyPluginsParams,
    Blob,
    Block,
    CheckPluginsParams,
    CheckPluginsResult,
    EventNumber,
    ExtensionEventParams,
    FindPluginsParams,
    FindPluginsResult,
    InputId,
    InteractionId,
    InteractionResponse,
    Job,
    JobId,
    ListCatalogResult,
    ListPluginsResult,
    ListSessionsParams,
    ListSessionsResult,
    LoginId,
    LoginOutcome,
    LoginResult,
    McpLoginResult,
    McpServer,
    NoticeLevel,
    NoticeParams,
    RemovePluginParams,
    SessionId,
    SessionRow,
    SessionSettings,
    SessionSnapshot,
    SessionTitle,
    SessionUpdate,
    SetApiKeyParams,
    StoredEvent,
    SyncPluginsResult,
  } from "yuke:protocol";
  import type { ModelRequest, TestCallResult } from "yuke:test";
  import type { ObjectSchema, ToolDisplayHints, ToolExecuteResult, ToolMedia } from "yuke:tools";

  /** What the start function of a tool gets for one call. */
  export interface CallRequest {
    /** The parsed JSON arguments of the model. */
    readonly arguments: unknown;
    readonly sessionId: string;
    readonly callId: string;
    /** The working folder of the session at the start of the call. */
    readonly folder: string;
    /** Send one text of the call to the consumer. */
    readonly output: (text: string) => void;
    readonly call: CallHost;
  }

  /** The result of a call. Rust checks it and fills the defaults. */
  export type Answer = Exclude<ToolExecuteResult, string>;

  /** A started job: its id and its log file. */
  export interface StartedJob {
    readonly id: string;
    readonly log: string;
  }

  /** The output and the cause of the end of a command: `exit`, `signal`, `timeout`, `cancelled`, or `moved`. */
  export type CommandEnd = {
    /** stdout and stderr in the order of their writes. A cut keeps a head and a tail around a marker. */
    readonly output: string;
  } & (
    | { readonly cause: "exit"; readonly code: number }
    | { readonly cause: "signal"; readonly signal: number }
    /** The deadline stopped the command. */
    | { readonly cause: "timeout" }
    /** A cancel of the call, or its end, stopped the command. */
    | { readonly cause: "cancelled" }
    /** A background request moved the running command to the job `id`, with its output in the file `log`. */
    | { readonly cause: "moved"; readonly id: string; readonly log: string }
  );

  /** The native functions that need the session or the life of a call. */
  export interface CallHost {
    /**
     * Run `command` in the workspace folder with a shell. Each chunk of output goes to `onOutput`. A cancel of the call
     * and the end of the call stop the command.
     */
    readonly exec: (
      command: string,
      limits: { readonly timeoutMs: number; readonly maxBytes: number },
      onOutput: (text: string) => void,
    ) => Promise<CommandEnd>;
    /** Start `command` in the workspace folder as a job, with an optional timeout. Its end reaches the session as a message. */
    readonly startJob: (command: string, timeoutMs: number | undefined) => Promise<StartedJob>;
    /**
     * Stop the job `id` of the session, and wait for its end: `stopped`. `unknown` when the session has no such job.
     * `stopping` when a cancel of the call ended the wait. The stop goes on.
     */
    readonly stopJob: (id: string) => Promise<"stopped" | "stopping" | "unknown">;
    /** The ids of the running jobs of the session. */
    readonly runningJobs: () => string[];
  }

  /** The plugin and open session of a tool change. */
  export interface ToolOwner {
    readonly open: number;
    readonly plugin: string;
  }

  /** The id of a tool change and the plugin whose definition it replaces. */
  export interface Registration {
    readonly id: number;
    readonly replaced: string | undefined;
  }

  /** Register a tool for its owner, or for every session without an owner. The last definition or name removal wins. */
  export function register<S extends ObjectSchema>(
    tool: {
      readonly name: string;
      readonly description: string;
      /** The JSON text of the schema of the arguments. */
      readonly inputSchema: string;
      readonly concurrency: "serial" | "parallel";
      readonly deferLoading: boolean | undefined;
      readonly hints: ToolDisplayHints<S> | undefined;
      readonly owner: ToolOwner | undefined;
    },
    start: (request: CallRequest) => Operation<Answer>,
  ): Registration;

  /** Remove a name from the owner's session and return the change id. A later definition restores the name. */
  export function removeTool(owner: ToolOwner, name: string): number;

  /** Remove the tool changes of `ids`. */
  export function unregister(ids: readonly number[]): void;

  /** Send a notice of the plugin `source`. */
  export function notify(source: string, level: NoticeLevel, message: string, sessionId: SessionId | undefined): void;

  /** Send the event `event` of the plugin `extension` to the clients, with the JSON value `data`. */
  export function emit(extension: string, event: string, data: unknown, sessionId: SessionId | undefined): void;

  /** The PNG bytes of the clipboard image, or `undefined` without an image. The read runs off the thread. */
  export function clipboardReadImage(): Promise<Uint8Array | undefined>;

  /**
   * Scale the image `bytes` of `mimeType` to fit a side of 2000 pixels and 3.75 MiB. A large image can become a JPEG,
   * so the result has its own `mimeType`. Other media and an image that does not decode stay as they are. The work
   * runs off the thread.
   */
  export function fitImage(bytes: Uint8Array, mimeType: string): Promise<{ bytes: Uint8Array; mimeType: string }>;

  /**
   * Send one request of a plugin to `model`. `settings` holds the settings that the caller gives; each other setting
   * keeps the default of the endpoint. A block of another shape or a bad setting throws a `TypeError`. A failed request rejects with an
   * `Error`, and a stop with `{ cancelled: true }`.
   */
  export function aiComplete(request: {
    readonly model: { readonly provider: string; readonly model: string };
    readonly system: string;
    readonly blocks: readonly unknown[];
    readonly settings: object;
    /** Each path is absolute. A path that does not read rejects with an `Error` that names the path. */
    readonly attachments: readonly ToolMedia[];
  }): Operation<import("yuke:ai").TextAnswer>;

  /**
   * The natives of the round of a `round.before` or `round.retry` request.
   * - `context` gives a new copy of the blocks of the context before the round.
   * - `tokens` gives the estimated tokens of each block of the view: `head`, then the last `kept` blocks of the
   *   context. A head that is not a list of blocks throws a `TypeError`.
   * - `sideRequest` sends the request of the round with the oldest `blockCount` blocks of the view, then `prompt`. The view
   *   is `head`, then the last `kept` blocks of the context. A head that is not a list of blocks throws a `TypeError`. A failed request
   *   rejects with an `Error`, and a stop with `{ cancelled: true }`.
   */
  export interface RoundNatives {
    readonly context: () => import("yuke:protocol").Block[];
    readonly tokens: (head: readonly unknown[], kept: number) => number[];
    readonly sideRequest: (options: {
      readonly head: readonly unknown[];
      readonly kept: number;
      readonly blocks: number;
      readonly prompt: string;
      readonly maxOutputTokens: number | undefined;
    }) => Operation<import("yuke:ai").TextAnswer>;
  }

  /** One event of a view: its snapshot first, then each later update, then the close of its session. */
  export type ViewEvent =
    | { readonly kind: "snapshot"; readonly snapshot: SessionSnapshot }
    | { readonly kind: "update"; readonly update: SessionUpdate }
    | "closed";

  /** Deliver the events of the views of this runtime to `deliver` with each view key. Call it once. */
  export function sessionsListen(deliver: (key: number, event: ViewEvent) => void): void;

  /** Open the session `id` when it is not open, hold it, and watch it as the view `key` with its last `tail` events. */
  export function sessionsOpen(request: readonly [key: number, id: SessionId, tail: number]): Promise<void>;

  /** End the hold and the view `key`. */
  export function sessionsRelease(key: number): void;

  /** One fact of `ctx.addListener`: its event and its data. The terminal interface sends `theme.changed`, not the host. */
  export type Fact = {
    [K in Exclude<keyof HostEvents, "theme.changed">]: { readonly event: K; readonly data: HostEvents[K] };
  }[Exclude<keyof HostEvents, "theme.changed">];

  /** Deliver the facts of this runtime to `deliver` with each watch key. Call it once. */
  export function factsListen(deliver: (key: number, fact: Fact) => void): void;

  /** Watch the facts of `event` as the watch `key`. The open sessions come first, as `session.opened` facts. */
  export function factsWatch(key: number, event: string): void;

  /** End the watch `key`. */
  export function factsRelease(key: number): void;

  export function sessionsCreate(
    request: readonly [settings: SessionSettings, parent: SessionId | undefined],
  ): Promise<SessionId>;

  export function sessionsFork(request: readonly [id: SessionId, through: EventNumber | undefined]): Promise<SessionId>;

  export function sessionsList(params: ListSessionsParams): Promise<ListSessionsResult>;

  export function sessionsGet(id: SessionId): Promise<SessionRow>;

  export function sessionsRemove(id: SessionId): Promise<null>;

  export function sessionsRename(request: readonly [id: SessionId, title: SessionTitle]): Promise<null>;

  export function sessionsEvents(
    request: readonly [id: SessionId, before: EventNumber | undefined, limit: number],
  ): Promise<StoredEvent[]>;

  /** Send `content` as a message of the user. The model reads `modelContent` in place of `content` when it is set. */
  export function sessionInput(
    request: readonly [id: SessionId, content: readonly Block[], modelContent: readonly Block[] | undefined],
  ): Promise<InputId>;

  /** Send a notification of `plugin`: the user sees `display`, and the model reads `text`. */
  export function sessionNotify(
    request: readonly [id: SessionId, plugin: string, display: string, text: string],
  ): Promise<InputId>;

  export function sessionIdle(id: SessionId): Promise<null>;

  export function sessionSetSettings(request: readonly [id: SessionId, settings: SessionSettings]): Promise<null>;

  export function sessionRemoveInput(request: readonly [id: SessionId, inputId: InputId]): Promise<boolean>;

  /** Save `bytes` in the store of session `id`. */
  export function sessionPutBlob(id: SessionId, bytes: Uint8Array): Promise<Blob>;

  /** The bytes of `blob` in the store of the session `id`. */
  export function sessionGetBlob(id: SessionId, blob: Blob): Promise<Uint8Array>;

  export function sessionStopJob(request: readonly [id: SessionId, jobId: JobId]): Promise<null>;

  export function sessionClose(id: SessionId): Promise<null>;

  export function sessionCancel(id: SessionId): void;

  export function sessionBackground(id: SessionId): void;

  export function sessionHasMovable(id: SessionId): boolean;

  export function sessionRespond(
    request: readonly [id: SessionId, interactionId: InteractionId, response: InteractionResponse],
  ): void;

  export function sessionJobs(id: SessionId): Job[];

  export function sessionMcpServers(id: SessionId): McpServer[];

  export function catalogList(all: boolean): Promise<ListCatalogResult>;

  export function authLogin(provider: string): Promise<LoginResult>;

  export function authWaitForLogin(id: LoginId): Promise<LoginOutcome>;

  export function authCancelLogin(id: LoginId): void;

  export function authSetApiKey(params: SetApiKeyParams): Promise<void>;

  export function authLogout(provider: string): Promise<void>;

  export function mcpLogin(request: readonly [id: SessionId, server: string]): Promise<McpLoginResult>;

  export function mcpCompleteLogin(request: readonly [id: LoginId, redirectUrl: string]): void;

  export function mcpCancelLogin(id: LoginId): void;

  export function mcpLogout(request: readonly [id: SessionId, server: string]): Promise<void>;

  export function pluginsList(nothing: null): Promise<ListPluginsResult>;

  export function pluginsSync(nothing: null): Operation<SyncPluginsResult>;

  export function pluginsCheck(params: CheckPluginsParams): Operation<CheckPluginsResult>;

  export function pluginsApply(params: ApplyPluginsParams): Promise<null>;

  export function pluginsFind(params: FindPluginsParams): Operation<FindPluginsResult>;

  export function pluginsAdd(params: AddPluginsParams): Operation<AddPluginsResult>;

  export function pluginsRemove(params: RemovePluginParams): Promise<Record<string, never>>;

  /** What the host of a test recorded. */
  export interface HostRecord {
    readonly notices: NoticeParams[];
    readonly events: ExtensionEventParams[];
    readonly requests: ModelRequest[];
  }

  /** Load the plugins and the model script of the host of a test. The given plugins hold their exports already. */
  export function testHostCreate(request: unknown): Operation<undefined>;

  /** What the host of the test recorded so far. */
  export function testHostRecord(): HostRecord;

  /** Close the sessions and the plugins of the host, then check the model script. */
  export function testHostClose(request: null): Operation<undefined>;

  /** How the terminal interface of yuke started. A runtime without a terminal interface throws. */
  export function tuiStartup(): Startup;

  /** A new socket path in the folder for temporary files, with no file yet. */
  export function testSocketPath(): string;

  /** Numbered lines, or an image. */
  export type Lines =
    | {
        /** Each line as `N: text` and a line feed. */
        readonly text: string;
        /** The first line that the read left out. */
        readonly next: number | undefined;
        /** A line that the read cut, because it alone is longer than the limit. */
        readonly cut: number | undefined;
      }
    | { readonly image: { readonly path: string; readonly mimeType: string } };

  /** At most `limit` lines from line `offset`, while they fit in `maxBytes`. */
  export function readLines(
    path: string,
    folder: string,
    offset: number,
    limit: number,
    maxBytes: number,
  ): Promise<Lines>;

  /** Run the hook point `point` of the session `id` with `event`. The answer is the decision of the host. */
  export function testHostRun(request: readonly [id: SessionId, point: string, event: unknown]): Operation<unknown>;

  /** Call the tool `tool` of the session `id` with `args`. The answer has the live texts of the call in order. */
  export function testHostCall(
    request: readonly [id: SessionId, tool: string, args: unknown],
  ): Operation<TestCallResult>;
}
