// The general native module of kvik: Rust functions for the built-in modules (crates/kvik/src/native). A tuple argument
// crosses as JSON, so an `undefined` item reaches Rust as `null`, and an optional item can take `undefined`.

// The general natives, which kvik keeps: the terminal, the file system, HTTP, processes, sockets, URLs, the console.
declare module "kvik:internal/native" {
  import type { Cursor } from "kvik:tui";
  import type { Frame } from "yuke:test";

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
  export function writeConsole(level: "debug" | "info" | "warn" | "error", text: string): void;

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
    /** The folder of the program, or the working folder of the process. */
    readonly cwd: string | undefined;
    readonly env: Readonly<Record<string, string>>;
    readonly clearEnv: boolean;
    /** Whether the runtime pipes stdout, and stderr. A stream without a pipe goes to the null device. The program gets no input. */
    readonly stdout: boolean;
    readonly stderr: boolean;
  }

  /** How a program ended. */
  export interface ProcessStatus {
    /** The exit code, or 128 and the number of the signal that ended the program. */
    readonly code: number;
    /** The name of the signal that ended the program, such as `SIGTERM`. */
    readonly signal: import("kvik:process").Signal | null;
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

  /** The value of the variable `name` of the process. `undefined` when it is missing or its value is not valid Unicode. */
  export function processEnv(name: string): string | undefined;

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
   * The file operations of `kvik:fs`. A relative path needs the absolute `folder`; a bad path throws a `TypeError`. A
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

  /** Start the frame loop with `event` and `draw`. A second call throws. Without a display, it and the grid calls throw. */
  export function termRun(event: (event: object) => void, draw: () => void): void;

  /** Ask for a frame in `delay` milliseconds. The earliest ask wins. */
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

  /** Ask the host to give the terminal to the shell until the shell resumes the process. */
  export function termSuspend(): void;

  /** Ask the host to load the plugins again in a new runtime, whose start event gets `snapshot`. */
  export function termReload(snapshot: string): void;

  /** The columns and the rows of the grid. */
  export function termSize(): [columns: number, rows: number];

  /** The light or dark class of the terminal background. */
  export function termBackground(): "dark" | "light";

  /** True when the terminal draws 24-bit color. */
  export function termTruecolor(): boolean;

  /** How the terminal interface started, as the JSON text of a `Startup` of `kvik:tui`. */
  export function termStartup(): string;

  /** The cells of `text`, a well-formed string. */
  export function termMeasure(text: string): number;

  /** The UTF-16 offset, the UTF-16 length, and the cells of each grapheme of `text`. */
  export function termGraphemes(text: string): Int32Array;

  /** The UTF-16 length of the longest grapheme prefix of `text` that fits in `cells`. */
  export function termFit(text: string, cells: number): number;

  /** The rows of `text` at `width` cells, as `[start, end, soft]` UTF-16 triples: all, or the first `head` rows. */
  export function termWrap(text: string, width: number, head: number): Int32Array;
}
