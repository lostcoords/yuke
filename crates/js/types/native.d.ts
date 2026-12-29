// The native module: Rust functions for the built-in modules (crates/js/src/native). A tuple argument crosses as JSON, so
// an `undefined` item reaches Rust as `null`, and an optional item can take `undefined`.

declare module "yuke:internal/native" {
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
    JobId,
    ListCatalogResult,
    ListPluginsResult,
    ListSessionsParams,
    ListSessionsResult,
    LoginId,
    LoginOutcome,
    LoginResult,
    McpLoginResult,
    NoticeLevel,
    NoticeParams,
    RemovePluginParams,
    RequestExtensionParams,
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
  import type { Frame, ModelRequest, TestCallResult } from "yuke:test";
  import type { ObjectSchema, ToolDisplayHints, ToolExecuteResult, ToolMedia } from "yuke:tools";
  import type { Cursor } from "yuke:tui";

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

  /** The UTF-8 bytes of `text`, a well-formed string. */
  export function encodeText(text: string): Uint8Array;
  /**
   * The UTF-8 text of `bytes`. A fatal decode throws a `TypeError` at an invalid sequence. With `stream`, `rest`
   * counts the bytes of an incomplete sequence at the end, which stay undecoded.
   */
  export function decodeText(
    bytes: Uint8Array,
    fatal: boolean,
    stream: boolean,
  ): { readonly text: string; readonly rest: number };

  /** The values of the getters of a `URL`. */
  export interface UrlParts {
    readonly href: string;
    readonly origin: string;
    readonly protocol: string;
    readonly username: string;
    readonly password: string;
    readonly host: string;
    readonly hostname: string;
    readonly port: string;
    readonly pathname: string;
    readonly search: string;
    readonly hash: string;
  }
  /** The components of a `URL` that `updateUrl` sets. */
  export type UrlComponent =
    | "protocol"
    | "username"
    | "password"
    | "host"
    | "hostname"
    | "port"
    | "pathname"
    | "search"
    | "hash";
  /** The URL of `input` against `base`, or `undefined` when `input` or `base` is not valid. */
  export function parseUrl(input: string, base: string | undefined): UrlParts | undefined;
  /** The URL `href` after the setter of `component` with `value`. These setters take each value. */
  export function updateUrl(href: string, component: "pathname" | "search" | "hash", value: string): UrlParts;
  /** The URL `href` after the setter of `component` with `value`, or `undefined` when the setter refuses `value`. */
  export function updateUrl(href: string, component: UrlComponent, value: string): UrlParts | undefined;
  /** The name-value pairs of `text`, an `application/x-www-form-urlencoded` string. */
  export function parseQuery(text: string): [name: string, value: string][];
  /** The `application/x-www-form-urlencoded` string of `pairs`. */
  export function serializeQuery(pairs: readonly (readonly [name: string, value: string])[]): string;

  /** The body of a fetched response. When QuickJS frees it, the connection closes. */
  export interface HttpBody {
    readonly __httpBody: never;
  }
  /** The head of a fetched response, and its body. Each header string holds one character for each byte. */
  export interface HttpHead {
    readonly status: number;
    readonly statusText: string;
    readonly headers: [name: string, value: string][];
    readonly body: HttpBody;
  }
  /**
   * Send one request and give its head. It follows no redirect. A failure rejects with `{ code, message }`, and a stop
   * with `{ cancelled: true }`.
   */
  export function httpSend(
    method: string,
    url: string,
    headers: readonly (readonly [name: string, value: string])[],
    body: Uint8Array,
  ): Operation<HttpHead>;
  /** The next chunk of `body`, or `undefined` at the end. It rejects as `httpSend` does. */
  export function httpRead(body: HttpBody): Operation<Uint8Array | undefined>;
  /** Close `body`. Its connection closes too, unless the whole body already arrived. */
  export function httpClose(body: HttpBody): void;

  /** A connection to a Unix socket. When QuickJS frees it, the socket closes. */
  export interface NetConnection {
    readonly __netConnection: never;
  }
  /** A listener on a Unix socket. When QuickJS frees it, the listener closes and removes its socket file. */
  export interface NetListener {
    readonly __netListener: never;
  }
  /**
   * Connect to the socket at `path`. A failure rejects with `{ code, message }`, where `code` is a POSIX name or
   * `undefined`. A stop rejects with `{ cancelled: true }`.
   */
  export function netConnect(path: string): Operation<NetConnection>;
  /** The next chunk from the peer, or `undefined` at the end. It rejects as `netConnect` does, and a closed connection as a stop. */
  export function netRead(connection: NetConnection): Promise<Uint8Array<ArrayBuffer> | undefined>;
  /** Write each byte of `bytes`. A closed connection rejects as a stop does. */
  export function netWrite(connection: NetConnection, bytes: Uint8Array): Promise<void>;
  /** Close `connection`. Each pending read and write then rejects as a stop does. */
  export function netClose(connection: NetConnection): void;
  /** Listen at `path`. An existing path stays as it is. A failure throws `{ code, message }`. */
  export function netListen(path: string): NetListener;
  /** The next connection to `listener`. A closed listener rejects as a stop does. */
  export function netAccept(listener: NetListener): Promise<NetConnection>;
  /**
   * Close `listener`, and remove its socket file. Each pending accept then rejects as a stop does. A second call does
   * nothing. A failed removal throws `{ code, message }`.
   */
  export function netUnlisten(listener: NetListener): void;
  /** A new socket path in the folder for temporary files, with no file yet. */
  export function testSocketPath(): string;

  /** Send an entry of `console`, a notice from the source `console`. */
  export function writeConsole(level: NoticeLevel, text: string): void;

  /** Send a notice of the plugin `source`. */
  export function notify(source: string, level: NoticeLevel, message: string, sessionId: SessionId | undefined): void;

  /** Send the event `event` of the plugin `extension` to the clients, with the JSON value `data`. */
  export function emit(extension: string, event: string, data: unknown, sessionId: SessionId | undefined): void;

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

  /** What `processSpawn` starts: a program with its arguments, without a shell. */
  export interface ProcessRequest {
    readonly command: string;
    readonly args: readonly string[];
    /** The absolute folder of the program. */
    readonly cwd: string;
    readonly env: Readonly<Record<string, string>>;
    readonly clearEnv: boolean;
    /** Whether yuke pipes stdout, and stderr. A stream without a pipe goes to the null device. The program gets no input. */
    readonly stdout: boolean;
    readonly stderr: boolean;
  }

  /** How a program ended. */
  export interface ProcessStatus {
    /** The exit code, or 128 and the number of the signal that ended the program. */
    readonly code: number;
    /** The name of the signal that ended the program, such as `SIGTERM`. */
    readonly signal: import("yuke:process").Signal | null;
  }

  /** A spawned program. A free of the child stops a program that still runs. */
  export interface ProcessChild {
    readonly __processChild: never;
  }

  /** Start `request` in its own process group. A program that does not start throws an `Error`. */
  export function processSpawn(request: ProcessRequest): { readonly child: ProcessChild; readonly pid: number };
  /** The status of the leader of the group at its exit. A failed wait rejects with an `Error`. */
  export function processStatus(child: ProcessChild): Promise<ProcessStatus>;
  /** The next chunk of the stream, or `undefined` at its end, after a close, or without a pipe. */
  export function processRead(
    child: ProcessChild,
    stream: "stdout" | "stderr",
  ): Promise<Uint8Array<ArrayBuffer> | undefined>;
  /** Close the pipe of the stream. A pending read of it gives `undefined`. */
  export function processClose(child: ProcessChild, stream: "stdout" | "stderr"): void;
  /** Send the signal `name` to the group. An unknown name, or a call after the exit of the leader, throws a `TypeError`. */
  export function processKill(child: ProcessChild, name: string): void;
  /**
   * Stop the group: SIGTERM, then SIGKILL after 2 seconds. After the exit of the leader, kill each process that it left
   * in the group.
   */
  export function processStop(child: ProcessChild): void;

  /** The value of the variable `name` of yuke. `undefined` when it is missing or its value is not valid Unicode. */
  export function processEnv(name: string): string | undefined;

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

  /** One operation in flight: its promise, and the function that asks it to stop. */
  export interface Operation<T> {
    readonly promise: Promise<T>;
    readonly cancel: () => void;
  }

  /** The kind of a path, without a follow of a symbolic link for `isSymlink`. */
  export interface Kind {
    readonly isFile: boolean;
    readonly isDirectory: boolean;
    readonly isSymlink: boolean;
  }

  /**
   * The file operations of `yuke:fs`. A relative path needs the absolute `folder`; a bad path throws a `TypeError`. A
   * failure rejects with `{ code, message, path, destination }`, and a stop with `{ cancelled: true }`.
   */
  export function fsReadFile(
    path: string,
    folder: string | undefined,
    position: number,
    length: number | undefined,
  ): Operation<Uint8Array>;
  export function fsReadTextFile(path: string, folder: string | undefined, fatal: boolean): Operation<string>;
  /** `atomic` comes only with `create`. */
  export function fsWriteFile(
    path: string,
    folder: string | undefined,
    data: Uint8Array | string,
    placement: "replace" | "append" | "atomic",
    creation: "create" | "existing" | "new",
    mode: number | undefined,
  ): Operation<undefined>;
  export function fsReadDir(path: string, folder: string | undefined): Operation<(Kind & { readonly name: string })[]>;
  export function fsStat(
    path: string,
    folder: string | undefined,
    follow: boolean,
  ): Operation<Kind & { readonly size: number; readonly mtime: number | undefined }>;
  export function fsMkdir(
    path: string,
    folder: string | undefined,
    recursive: boolean,
    mode: number | undefined,
  ): Operation<undefined>;
  export function fsRemove(
    path: string,
    folder: string | undefined,
    recursive: boolean,
    force: boolean,
  ): Operation<undefined>;
  export function fsRename(source: string, destination: string, folder: string | undefined): Operation<undefined>;

  /** At most `limit` lines from line `offset`, while they fit in `maxBytes`. */
  export function readLines(
    path: string,
    folder: string,
    offset: number,
    limit: number,
    maxBytes: number,
  ): Promise<Lines>;

  /** A color of the terminal grid: a palette index from 0 to 255, `#` and six hex digits, or `reset`. */
  export type TermColor = number | `#${string}` | "reset";
  /** A style of the terminal grid. */
  export interface TermStyle {
    readonly fg?: TermColor;
    readonly bg?: TermColor;
    /** The underline color. It does not turn the underline on. */
    readonly ul?: TermColor;
    readonly bold?: boolean;
    readonly dim?: boolean;
    readonly italic?: boolean;
    readonly reverse?: boolean;
    readonly underline?: boolean;
  }
  /** The functions of the frame loop. The host calls each one without a `this`. */
  export interface TermHandler {
    readonly event: (event: object) => void;
    readonly draw: () => void;
    /** What a reload waits for before `snapshot`, or `undefined` for no wait. The host asks again after each wait. */
    readonly waitForIdle: () => Promise<void> | undefined;
    /** Give what the next runtime of a reload keeps. No event and no draw come after it. */
    readonly snapshot: () => string;
    /** Give the text of the user that a quit loses. No event and no draw come after it. */
    readonly unsavedText: () => string | undefined;
  }
  /**
   * Start the frame loop with `handler`. The events that came earlier wait for it. A second call throws. Without a
   * display, it and the grid calls throw.
   */
  export function termRun(handler: TermHandler): void;
  /** Ask for a frame in `delay` milliseconds. The earliest ask wins, and asked frames come at most 60 times a second. */
  export function termRequestFrame(delay: number): void;
  /** Blank a rectangle of the next frame with `style`. */
  export function termFill(x: number, y: number, width: number, height: number, style: TermStyle | undefined): void;
  /**
   * Write `text`, a well-formed string, on the row `y` of the next frame from the column `x`. The cell can lie outside
   * the grid. Only the cells from the column `left` to before the column `right` show, and a grapheme that the clip
   * splits leaves its shown cells blank. Return the column after the whole text.
   */
  export function termText(
    x: number,
    y: number,
    text: string,
    style: TermStyle | undefined,
    left: number,
    right: number,
  ): number;
  /** Show the cursor of the next frame, or hide it with `undefined`. */
  export function termCursor(cursor: Cursor | undefined): void;
  /**
   * Show `title` as the window title from the next frame on, or the title of the shell with `undefined`. The grid
   * drops control characters.
   */
  export function termTitle(title: string | undefined): void;
  /** Send `text`, a well-formed string, to the clipboard of the terminal with OSC 52. */
  export function termCopy(text: string): void;
  /**
   * Read the size of the image `bytes` from its header, and give it an image id. The first `termImage` of the id
   * decodes it, scaled to fit the pixels of its cells when the terminal reports them and to at most 768 pixels on its
   * longest side, and a frame after the decode shows it. The promise rejects when the header does not read.
   */
  export function termCreateImage(bytes: Uint8Array): Promise<{ id: number; width: number; height: number }>;
  /** Delete the image `id`, also in the terminal. A live image resolves the promises of its updates with `undefined`. */
  export function termDeleteImage(id: number): void;
  /** Give a live image an id. It draws nothing until a draw after its first update. */
  export function termCreateLiveImage(): number;
  /**
   * Decode the image `bytes` at once as the next frame of the live image `id`. The first draw after the decode shows
   * the frame. It resolves with the size of the frame when a draw showed it, or with `undefined` when a newer update
   * or a delete replaced it before that. Without a display it resolves with the size at once. It throws when the
   * header does not read.
   */
  export function termUpdateLiveImage(
    id: number,
    bytes: Uint8Array,
  ): Promise<{ width: number; height: number } | undefined>;
  /**
   * Write the kitty image `id` on the next frame in `columns` × `rows` placeholder cells from the cell (`x`, `y`). Only
   * the cells of `clip`, `[left, top, right, bottom]`, show. A new size gives the image a new placement. Another
   * terminal with 24-bit color gets half-blocks, and a terminal without it gets nothing.
   */
  export function termImage(
    x: number,
    y: number,
    id: number,
    columns: number,
    rows: number,
    clip: readonly [left: number, top: number, right: number, bottom: number],
  ): void;
  /** True when `termImage` draws: with kitty images, or with half-blocks in a terminal with 24-bit color. */
  export function termImages(): boolean;
  /** The size of one cell in pixels, or `undefined` when the terminal reports no pixels. */
  export function termCellPixels(): [width: number, height: number] | undefined;
  /** A grid of cells that no terminal shows, for the frame tests. It draws with the rules of the terminal grid. */
  export class TestScreen {
    constructor(columns: number, rows: number);
    /** Change the size and blank the grid. */
    resize(columns: number, rows: number): void;
    /** Blank the grid and hide the cursor. */
    clear(): void;
    /** As `termText`, on this grid. */
    text(x: number, y: number, text: string, style: TermStyle | undefined, left: number, right: number): number;
    fill(x: number, y: number, width: number, height: number, style: TermStyle | undefined): void;
    /** As `termImage`, on this grid. */
    image(
      x: number,
      y: number,
      id: number,
      columns: number,
      rows: number,
      clip: readonly [left: number, top: number, right: number, bottom: number],
    ): void;
    cursor(cursor: Cursor | undefined): void;
    /** The cells and the cursor. A hidden cursor gives no `cursor` key. */
    frame(): Omit<Frame, "cursor"> & { readonly cursor?: Cursor };
  }
  /** Ask the host to quit. The host writes `text`, when there is one, after it restores the terminal. */
  export function termQuit(text: string | undefined): void;
  /** Ask the host to give the terminal to the shell until it resumes yuke. */
  export function termSuspend(): void;
  /**
   * Load the terminal parts of the plugins again in a new runtime, whose start event gets the snapshot of this one. With
   * `server`, load the server parts and the providers first, after the running turns. Then a failure is a notice, and the
   * calls while one runs give one more reload.
   */
  export function termReload(server: boolean): void;
  /** The columns and the rows of the grid. */
  export function termSize(): [columns: number, rows: number];
  /** The light or dark class of the terminal background. */
  export function termBackground(): "dark" | "light";
  /** True when the terminal draws 24-bit color. */
  export function termTruecolor(): boolean;
  /** How the terminal interface started, as the JSON text of a `Startup` of `yuke:tui`. */
  export function termStartup(): string;
  /** The cells of `text`, a well-formed string. */
  export function termMeasure(text: string): number;
  /** The UTF-16 offset, the UTF-16 length, and the cells of each grapheme of `text`. */
  export function termGraphemes(text: string): Int32Array;
  /** The UTF-16 length of the longest grapheme prefix of `text` that fits in `cells`. */
  export function termFit(text: string, cells: number): number;
  /** The rows of `text` at `width` cells, as `[start, end, soft]` UTF-16 triples: all, or the first `head` rows. */
  export function termWrap(text: string, width: number, head: number): Int32Array;

  /** One event of a view: its snapshot first, then each later update, then the close of its session. */
  export type ViewEvent =
    | { readonly kind: "snapshot"; readonly snapshot: SessionSnapshot }
    | { readonly kind: "update"; readonly update: SessionUpdate }
    | "closed";
  /** The session functions of one part of the plugins. */
  export interface SessionNatives {
    /** Open the session `id` when it is not open, hold it, and watch it as the view `key` with its last `tail` events. */
    readonly sessionsOpen: (request: readonly [key: number, id: SessionId, tail: number]) => Promise<void>;
    /** End the hold and the view `key`. */
    readonly sessionsRelease: (key: number) => void;
    readonly sessionsRemove: (id: SessionId) => Promise<null>;
    readonly sessionsRename: (request: readonly [id: SessionId, title: SessionTitle]) => Promise<null>;
    /** Watch the facts of `event` as the watch `key`. The open sessions come first, as `session.opened` facts. */
    readonly factsWatch: (key: number, event: string) => void;
    readonly sessionsCreate: (
      request: readonly [settings: SessionSettings, parent: SessionId | undefined],
    ) => Promise<SessionId>;
    readonly sessionsFork: (request: readonly [id: SessionId, through: EventNumber | undefined]) => Promise<SessionId>;
    readonly sessionsList: (params: ListSessionsParams) => Promise<ListSessionsResult>;
    readonly sessionsGet: (id: SessionId) => Promise<SessionRow>;
    /** End the watch `key`. */
    readonly factsRelease: (key: number) => void;
    readonly sessionsEvents: (
      request: readonly [id: SessionId, before: EventNumber | undefined, limit: number],
    ) => Promise<StoredEvent[]>;
    /** Send `content` as a message of the user. The model reads `modelContent` in place of `content` when it is set. */
    readonly sessionInput: (
      request: readonly [id: SessionId, content: readonly Block[], modelContent: readonly Block[] | undefined],
    ) => Promise<InputId>;
    /** Send a notification of `plugin`: the user sees `display`, and the model reads `text`. */
    readonly sessionNotify: (
      request: readonly [id: SessionId, plugin: string, display: string, text: string],
    ) => Promise<InputId>;
    readonly sessionSetSettings: (request: readonly [id: SessionId, settings: SessionSettings]) => Promise<null>;
    readonly sessionStopJob: (request: readonly [id: SessionId, jobId: JobId]) => Promise<null>;
    readonly sessionRemoveInput: (request: readonly [id: SessionId, inputId: InputId]) => Promise<boolean>;
    readonly sessionRespond: (
      request: readonly [id: SessionId, interactionId: InteractionId, response: InteractionResponse],
    ) => Promise<void>;
    /** Save `bytes` in the store of session `id`. */
    readonly sessionPutBlob: (id: SessionId, bytes: Uint8Array) => Promise<Blob>;
    readonly sessionIdle: (id: SessionId) => Promise<null>;
    /** The bytes of `blob` in the store of the session `id`. */
    readonly sessionGetBlob: (id: SessionId, blob: Blob) => Promise<Uint8Array>;
    readonly sessionClose: (id: SessionId) => Promise<null>;
    readonly sessionCancel: (id: SessionId) => void;
    readonly sessionBackground: (id: SessionId) => void;
    readonly mcpLogin: (request: readonly [id: SessionId, server: string]) => Promise<McpLoginResult>;
    readonly mcpLogout: (request: readonly [id: SessionId, server: string]) => Promise<void>;
    readonly pluginsList: (nothing: null) => Promise<ListPluginsResult>;
    readonly pluginsSync: (nothing: null) => Operation<SyncPluginsResult>;
    readonly pluginsRemove: (params: RemovePluginParams) => Promise<Record<string, never>>;
    readonly mcpCompleteLogin: (request: readonly [id: LoginId, redirectUrl: string]) => Promise<void>;
    readonly pluginsCheck: (params: CheckPluginsParams) => Operation<CheckPluginsResult>;
    readonly pluginsFind: (params: FindPluginsParams) => Operation<FindPluginsResult>;
    readonly mcpCancelLogin: (id: LoginId) => void;
    readonly pluginsApply: (params: ApplyPluginsParams) => Promise<null>;
    readonly catalogList: (all: boolean) => Promise<ListCatalogResult>;
    /** Send a request to the server part of a plugin. The cancel aborts its handler. */
    readonly extensionRequest: (params: RequestExtensionParams) => Operation<unknown>;
    readonly pluginsAdd: (params: AddPluginsParams) => Operation<AddPluginsResult>;
    readonly authLogin: (provider: string) => Promise<LoginResult>;
    readonly authWaitForLogin: (id: LoginId) => Promise<LoginOutcome>;
    readonly authSetApiKey: (params: SetApiKeyParams) => Promise<void>;
    readonly authCancelLogin: (id: LoginId) => void;
    readonly authLogout: (provider: string) => Promise<void>;
  }
  /** The functions of the server parts: they call the app. */
  export const serverSessions: SessionNatives;
  /** The functions of the terminal parts: they go through the client of the server. */
  export const clientSessions: SessionNatives;
  /** Settles after the listeners of the views and of the facts got each event so far. */
  export function delivered(): Promise<void>;
  /** Deliver the events of the views of this runtime to `deliver` with each view key. Call it once. */
  export function sessionsListen(deliver: (key: number, event: ViewEvent) => void): void;
  /** One fact of `ctx.addListener`: its event and its data. The terminal interface sends `theme.changed`, not the host. */
  export type Fact = {
    [K in Exclude<keyof HostEvents, "theme.changed">]: { readonly event: K; readonly data: HostEvents[K] };
  }[Exclude<keyof HostEvents, "theme.changed">];
  /** Deliver the facts of this runtime to `deliver` with each watch key. Call it once. */
  export function factsListen(deliver: (key: number, fact: Fact) => void): void;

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
  /** See `waitForSettled` of `yuke:test`. */
  export function testWaitForSettled(): Promise<undefined>;
  /** Run the hook point `point` of the session `id` with `event`. The answer is the decision of the host. */
  export function testHostRun(request: readonly [id: SessionId, point: string, event: unknown]): Operation<unknown>;
  /** Call the tool `tool` of the session `id` with `args`. The answer has the live texts of the call in order. */
  export function testHostCall(
    request: readonly [id: SessionId, tool: string, args: unknown],
  ): Operation<TestCallResult>;
}
