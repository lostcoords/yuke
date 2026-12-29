// The declaration of the public module `yuke:test`.

/**
 * Tests for `yuke test`. A test file registers its tests at the top level.
 * - The runner runs the tests of a file one by one, in the order of their registration.
 * - Each test runs in a fresh runtime. No state of one test reaches the next test.
 * - A test passes when its function returns, or when its promise fulfills.
 * - A test fails when it throws, when its promise rejects, or when the runtime reports a fault while it runs, such as
 *   a rejection that no code handles. A test awaits its work, so a fault belongs to it.
 * - A test runs until it ends. Ctrl+C stops a run with a test that hangs.
 * - The assertions have the names and the order of the arguments of `@std/assert`. Each one throws an `Error` when it
 *   fails.
 * - A stack line of a TypeScript file can name an earlier line than the source. The transpiler removes the type
 *   declarations and has no source map yet. Read the code at the failure to find the assertion.
 *
 * ```ts
 * import { assert, assertEquals, assertRejects, test } from "yuke:test";
 *
 * test("a page holds its limit", async () => {
 *   assertEquals(await page(2), { items: [1, 2], next: 3 });
 *   const error = await assertRejects(() => page(-1));
 *   assert(error instanceof RangeError);
 *   assertEquals(error.message, "the limit is negative");
 * });
 * ```
 */
declare module "yuke:test" {
  import type { UnixListener } from "yuke:net";
  import type {
    ParsedToolCall,
    PluginSession,
    RoundFailureKind,
    ServerApply,
    ToolCallResult,
    TuiApply,
  } from "yuke:plugins";
  import type {
    Block,
    DisplayBlock,
    ExtensionEventParams,
    ExtensionRequestParams,
    FinishReason,
    InputKind,
    InputSource,
    NoticeParams,
    QuestionAnswer,
    RequestSettings,
    SessionId,
    SessionSettings,
    ToolDefinition,
  } from "yuke:protocol";
  import type { ObjectSchema, ToolMedia } from "yuke:tools";
  import type { Interaction, Transcript } from "yuke:transcript";
  import type {
    ClipboardImage,
    Cursor,
    KeyEvent,
    Mount,
    MouseEvent,
    Point,
    Size,
    Startup,
    Tui,
    ViewFactory,
  } from "yuke:tui";

  /** A color of a frame cell: a palette index from 0 to 255, or `#` and six lower-case hex digits. */
  export type ScreenColor = number | `#${string}`;

  /** The style of a frame cell: each color that is not the default, and each attribute that is on. */
  export interface CellStyle {
    readonly fg?: ScreenColor;
    readonly bg?: ScreenColor;
    readonly underlineColor?: ScreenColor;
    readonly bold?: true;
    readonly dim?: true;
    readonly italic?: true;
    readonly reverse?: true;
    readonly underline?: true;
  }

  export interface ScreenCell {
    readonly text: string;
    /** The cells of the grapheme. 0 is the second cell of a wide grapheme, with no text. */
    readonly width: 0 | 1 | 2;
    readonly style: CellStyle;
  }

  /** One drawn frame: the rows of cells, and the cursor in screen cells. */
  export interface Frame extends Size {
    readonly cells: readonly (readonly ScreenCell[])[];
    readonly cursor: Cursor | undefined;
    /** The window title that the frame gave the terminal, or `undefined` for the title of the shell. */
    readonly title: string | undefined;
  }

  /** The surface of a plugin in a frame test. `close()` removes its registrations and mounts, as a plugin stop does. */
  export interface TestSurface extends Mount {
    readonly tui: Tui;
  }

  /**
   * A terminal interface in a test: the real core, keymap, scene, and styles on a grid of cells. Each input method
   * handles its event, then draws a frame. `[Symbol.dispose]()` closes each surface.
   */
  export interface FrameTest extends Disposable {
    /** The last drawn frame. */
    readonly frame: Frame;
    /** The text of each quit that reached the driver, the oldest first. A quit without text gives `undefined`. */
    readonly quits: readonly (string | undefined)[];
    /** The texts that `tui.clipboard.writeText` sent, the oldest first. */
    readonly copies: readonly string[];
    /** The image that `tui.clipboard.readImage` gives. The default is none. */
    clipboard: ClipboardImage | undefined;
    /** A new surface for the plugin `name`. */
    surface: (name: string) => TestSurface;
    draw: () => Frame;
    /** Draw a frame, and give the text of each row without its trailing spaces. */
    rows: () => string[];
    /** Draw a frame, and give the text of `rows`, one row on each line. */
    text: () => string;
    /** Draw a frame, and give the first cell of the first match of `text`, or `undefined`. */
    find: (text: string) => Point | undefined;
    /** As `find`, but fail the test with the screen when `text` is not on it. */
    at: (text: string) => Point;
    /** Press a key event, or the keys of a key spec such as `ctrl+k v`, one after the other. */
    key: (event: KeyEvent | string) => void;
    /** A mouse event in screen cells. */
    mouse: (event: MouseEvent) => void;
    /** Press and release the left button at the cell `column`, `row`, without modifiers. */
    click: (column: number, row: number) => void;
    /** Press the left button at `from`, drag to `to`, and release it there, without modifiers. */
    drag: (from: Point, to: Point) => void;
    paste: (text: string) => void;
    resize: (size: Size) => void;
    /** Send the start event, so the main view shows. A `snapshot` from `snapshot()` gives it its saved value. */
    start: (snapshot?: string) => void;
    /** What a reload gives the start event of the next runtime: the saved value of the main view. */
    snapshot: () => string;
    /**
     * The wait of a reload before `snapshot()`, or `undefined` when nothing holds it. A reload asks again after each wait.
     * See `waitForIdle` of `View`.
     */
    waitForIdle: () => Promise<void> | undefined;
    /** The text that yuke writes when the interface ends with an error. See `unsavedText` of `View`. */
    unsavedText: () => string | undefined;
    /** Send a notice of the host or of a plugin, as the terminal does. */
    notice: (notice: NoticeParams) => void;
    /**
     * Move the clock of the frame by `ms` milliseconds. Each due `tui.addTimer` callback and key sequence timeout runs in
     * time order. Then the frame draws. Other timers run on real time.
     */
    advance: (ms: number) => void;
  }

  /**
   * A frame test of `size`. `create` makes a root that covers the main view. `startup` is the `tui.startup` of each
   * surface. The default is `{ folder: "/" }`, and a missing `version` is `0.0.0`.
   */
  export function createFrame(
    size: Size,
    create?: ViewFactory,
    startup?: Omit<Startup, "version"> & { readonly version?: string | undefined },
  ): FrameTest;

  /** Add the test `name`. The runner awaits the promise of `fn`. */
  export function test(name: string, fn: () => void | Promise<void>): void;

  /** Fail when `condition` is falsy. After the call, TypeScript knows that `condition` is truthy. */
  export function assert(condition: unknown, message?: string): asserts condition;

  /**
   * Fail when `actual` differs from `expected`. The comparison is deep and strict:
   * - Primitives compare with `Object.is`, so `NaN` equals `NaN`, and `-0` differs from `0`.
   * - Two objects need the same prototype.
   * - Arrays and typed arrays compare their elements.
   * - Maps compare their entries, and a key matches by identity. Sets compare their values. Dates compare their times.
   * - Errors also compare their name and message.
   * - Other objects compare their own enumerable keys, also symbols. A missing key differs from a key with the value
   *   `undefined`.
   *
   * The failure names the first path that differs, with both values. `message` comes first in it.
   */
  export function assertEquals(actual: unknown, expected: unknown, message?: string): void;

  /** Call `fn`, and return what it throws. Fail when `fn` returns. `message` comes first in the failure. */
  export function assertThrows(fn: () => unknown, message?: string): unknown;

  /** Await the promise of `fn`, and return its reason. Fail when it fulfills. `message` comes first in the failure. */
  export function assertRejects(fn: () => PromiseLike<unknown>, message?: string): Promise<unknown>;

  /**
   * Wait until no work of the runtime can go on: each promise, file operation, and host task. The wait moves the clock
   * of the timers by 1 ms. It does not wait for a later timer, a child process, a socket peer, or a promise that the
   * test holds.
   */
  export function waitForSettled(): Promise<void>;

  /** The scratch folder of the test: an empty folder for this test alone. Its path has no symbolic link. */
  export function folder(): string;

  /**
   * A listener for tests of `yuke:net`, at a new socket path in the folder for temporary files. A failure throws a
   * `ConnectionError`.
   */
  export function listenOnTemporarySocket(): UnixListener;

  // The host of plugins under test: an app with a scripted model, in the runtime of the test.

  /** The services of a part under test, as in a manifest. */
  interface PartServices {
    readonly uses?: readonly string[] | undefined;
    readonly provides?: readonly string[] | undefined;
    /** The schema of the options, as the `optionsSchema` export of an entry. */
    readonly optionsSchema?: ObjectSchema | undefined;
  }

  /** The exports of a server part, for example of `import * as server from "../server.ts"`, and its services. */
  export interface ServerUnderTest extends PartServices {
    // `any` lets a plugin keep the option type of its exports.
    // biome-ignore lint/suspicious/noExplicitAny: the options of each plugin have their own type.
    readonly apply?: ServerApply<any> | undefined;
    // biome-ignore lint/suspicious/noExplicitAny: the options of each plugin have their own type.
    readonly session?: PluginSession<any> | undefined;
  }

  /** The exports of a terminal part, for example of `import * as tui from "../tui.ts"`, and its services. */
  export interface TuiUnderTest extends PartServices {
    // biome-ignore lint/suspicious/noExplicitAny: the options of each plugin have their own type.
    readonly apply?: TuiApply<any> | undefined;
  }

  /**
   * A plugin under test: the exports of its parts, a folder with its `plugin.json`, or a bundled plugin of yuke by name,
   * such as `chat`. `import.meta.dirname` names the folder of the module that holds the code: the entry of a folder, or
   * the module that defines the exports. A terminal part runs only with the `frame` of `createHost`.
   */
  export type PluginUnderTest = (
    | {
        /** The name of the plugin, as in a manifest. */
        readonly name: string;
        readonly server?: ServerUnderTest | undefined;
        readonly tui?: TuiUnderTest | undefined;
      }
    | {
        /**
         * The folder of the plugin. A relative folder starts in the working folder of `yuke test`. The host reads its
         * `plugin.json`, as for a plugin in `config.json`.
         */
        readonly folder: string;
      }
    | {
        /** The name of the bundled plugin. */
        readonly bundled: string;
      }
  ) & {
    /** The options of the plugin, as `config.json` gives them. */
    readonly options?: Readonly<Record<string, unknown>> | undefined;
    /**
     * The data folder of the plugin, for a test that saves its files before the load. A relative folder starts in the
     * working folder of `yuke test`. The default is a new folder of the host.
     */
    readonly dataDir?: string | undefined;
  };

  // biome-ignore lint/complexity/noUselessEmptyExport: without it, an ambient module exports the helper types of `reply` too.
  export {};

  /** One scripted answer of the fake model. Make it with `reply`. */
  export type Reply =
    | { readonly kind: "text"; readonly text: string; readonly inputTokens: number }
    | {
        readonly kind: "toolCalls";
        readonly text: string;
        readonly calls: readonly ScriptedCall[];
        readonly inputTokens: number;
      }
    | { readonly kind: "cut"; readonly calls: readonly ScriptedCall[] }
    | { readonly kind: "overloaded" }
    | { readonly kind: "overflow" }
    | { readonly kind: "failed"; readonly text: string }
    | { readonly kind: "stall"; readonly text: string };

  /** One tool call of a scripted answer. */
  interface ScriptedCall {
    readonly name: string;
    readonly args: unknown;
  }

  /** The options of an answer: the input tokens of its usage, for a test of the context window. */
  interface ReplyOptions {
    readonly inputTokens?: number | undefined;
  }

  /** The options of an answer with calls. */
  interface CallsOptions extends ReplyOptions {
    /** The text of the answer before its calls. */
    readonly text?: string | undefined;
  }

  /** The makers of the scripted answers. */
  export const reply: {
    /** A complete answer with the text `text`. */
    readonly text: (text: string, options?: ReplyOptions) => Reply;
    /** A complete answer with calls, such as `toolCalls([{ name: "read", args: { path: "a.ts" } }])`. */
    readonly toolCalls: (calls: readonly ScriptedCall[], options?: CallsOptions) => Reply;
    /** An answer with calls that the output limit cut. */
    readonly cut: (calls: readonly ScriptedCall[]) => Reply;
    /** An overload error before any output. The retry policy of yuke sends the request again. */
    readonly overloaded: () => Reply;
    /** A context overflow before any output. The retry policy skips it, so the `round.retry` hooks get the failure. */
    readonly overflow: () => Reply;
    /** An answer that streams `text`, then fails. The request fails without a retry. */
    readonly failed: (text: string) => Reply;
    /** An answer that streams `text` and never ends, for a test of a cancel. */
    readonly stall: (text?: string) => Reply;
  };

  /** One request that the fake model got. */
  export interface ModelRequest {
    readonly system: string;
    /**
     * Each message of the request in the order and with the roles of its protocol. The text holds the text parts and
     * the tool result contents, one per line. The OpenAI Responses protocol gives a tool result the role `tool`.
     */
    readonly messages: readonly { readonly role: string; readonly text: string }[];
    /** The names of the tools of the request. */
    readonly tools: readonly string[];
    /** The body as the provider got it. */
    readonly body: unknown;
  }

  /** A request of a plugin to the user in a session of the host. */
  export interface TestQuestion extends Interaction {
    readonly sessionId: SessionId;
  }

  /** What `createHost` gets. */
  export interface HostOptions {
    /** The plugins under test, in list order. A provider loads before the plugins that use it. */
    readonly plugins: readonly PluginUnderTest[];
    /**
     * The terminal of the host. With it, the terminal part of each plugin runs, `ctx.tui` is a surface of this frame,
     * which stops with the plugin, and the frame shows each notice of the host. Without it, no terminal part runs, as in
     * `yuke --rpc`. Create the frame before the host, so that the host closes first.
     *
     * In a test both parts of a plugin run in one engine, and in yuke each part has its own. The parts of a `folder` share
     * no module in a test either. The parts that a test gives as exports share the modules of the test, and a terminal
     * part of a test can call a model, so check these two in yuke itself.
     */
    readonly frame?: FrameTest | undefined;
    /**
     * The replies of the fake model of the sessions, in order. Each request takes the next reply. The host writes the
     * reply in the stream format of the protocol of the request. A request after the last reply fails. A reply without
     * a request fails the test at the close of the host.
     */
    readonly replies?: readonly Reply[] | undefined;
    /**
     * The answers to each request, one per question. `undefined` cancels the request. Without the function, each
     * request gets `undefined`, as with no client. A promise keeps the request open until it settles.
     */
    readonly onQuestion?:
      | ((
          question: TestQuestion,
        ) => readonly QuestionAnswer[] | undefined | Promise<readonly QuestionAnswer[] | undefined>)
      | undefined;
    /**
     * The answer to each request of a plugin to the client. The plugin gets a JSON copy of the return, and
     * `undefined` gives `null`. A throw of a `ClientRequestError` is the error answer. Another throw or rejection
     * fails the test. Without the function, each request rejects at once, as with no client. A promise keeps the
     * request open until it settles.
     */
    readonly onClientRequest?: ((request: ExtensionRequestParams) => unknown) | undefined;
  }

  /**
   * Start a host for the plugins under test. The host is an app of yuke with an in-memory store. Its fixed models are
   * `test/messages`, `test/chat`, `test/responses`, and `test/responses-small`. The built-in catalog stays available.
   * It loads only the plugins under test, so a bundled plugin loads only when the list names it. It does not wait
   * before a retry. A test creates one host. The end of the test closes it.
   */
  export function createHost(options: HostOptions): Promise<Host>;

  /** The host of a test. `await using` closes it at the end of its block. */
  export interface Host extends AsyncDisposable {
    /** The notices of the plugins and of the app so far. */
    readonly notices: readonly NoticeParams[];
    /** The events of the plugins so far. */
    readonly events: readonly ExtensionEventParams[];
    /** The questions of the plugins so far. */
    readonly questions: readonly TestQuestion[];
    /** The requests that the fake model got so far. */
    readonly requests: readonly ModelRequest[];
    /**
     * Create a session and open it. The model defaults to `test/messages`. The settings default to the endpoint
     * defaults. The workspace defaults to the folder of the test. The host has no login, so a provider with a login
     * fails.
     */
    readonly openSession: (settings?: Partial<SessionSettings>) => Promise<TestSession>;
    /**
     * Close the sessions and the plugins. Then check the fake model. A reply without a request fails the test, also
     * when the test catches the rejection. A second call gives the same promise.
     */
    readonly close: () => Promise<void>;
  }

  /**
   * The plain data of a round, for `round.before` and `round.retry`. The host makes the functions of the event. The
   * model of the round is the model of the session, as in a turn.
   */
  export interface TestRound {
    readonly blocks: readonly Block[];
    /**
     * The context window of the round. `null` gives a round with no known window. Without it, the round has the
     * window of the model of the session.
     */
    readonly contextWindow?: number | null | undefined;
    readonly inputTokens?: number | undefined;
    readonly system?: string | undefined;
    readonly tools?: readonly ToolDefinition[] | undefined;
    readonly settings?: RequestSettings | undefined;
  }

  /** The event of each hook point for `runHook`, as plain data. */
  export interface HookEvents {
    readonly "tool.before": { readonly call: ParsedToolCall };
    readonly "tool.after": {
      readonly call: ParsedToolCall;
      /** The result of the call. The host stores each media item, as for the result of a tool. */
      readonly result: {
        readonly text: string;
        readonly isError: boolean;
        readonly media?: readonly ToolMedia[] | undefined;
        readonly display?: readonly DisplayBlock[] | undefined;
      };
    };
    readonly "round.before": TestRound;
    readonly "round.retry": TestRound & {
      readonly failure: { readonly kind: RoundFailureKind };
      readonly retries?: number | undefined;
    };
    readonly "round.after": {
      readonly text: string;
      readonly finishReason?: FinishReason | undefined;
      readonly continues?: number | undefined;
    };
    readonly "input.before": {
      readonly source: InputSource;
      readonly kind: InputKind;
      /** The blocks of the input. The host stores each media item, and the handlers get it as a media block. */
      readonly blocks: readonly (Block | ToolMedia)[];
    };
    readonly "prompt.build": { readonly sections: Readonly<Record<string, string>> };
  }

  /** The plan of a round as the host keeps it. */
  export interface RoundPlan {
    readonly replace?: { readonly head: readonly Block[]; readonly keep: number };
    /** The id of the model of the round. */
    readonly model?: string;
    readonly settings?: RequestSettings;
  }

  /** The decision of the host at each hook point, after each handler ran. */
  export interface HookResults {
    readonly "tool.before": "run" | { readonly deny: string };
    readonly "tool.after": TestToolResult;
    readonly "round.before": RoundPlan;
    readonly "round.retry": RoundPlan | undefined;
    readonly "round.after": "proceed" | "stop";
    readonly "input.before":
      | "keep"
      | "remove"
      | { readonly replace: { readonly blocks: readonly (Block | TestMedia)[] } };
    readonly "prompt.build": { readonly sections: Readonly<Record<string, string>> };
  }

  /** A media item that the host gives back, with its bytes from the store. */
  export interface TestMedia {
    readonly mimeType: string;
    readonly size: number;
    readonly bytes: Uint8Array;
  }

  /** The result of a tool call as the host gives it back: a `ToolCallResult` with the bytes of its media. */
  export interface TestToolResult extends Omit<ToolCallResult, "media"> {
    readonly media: readonly TestMedia[];
  }

  /** The result of `call`: the result of the tool, and the live texts of the call. */
  export interface TestCallResult extends TestToolResult {
    /** The live texts of the call, in order. */
    readonly output: readonly string[];
  }

  /** The options of an operation of a session. An abort of `signal` cancels it, and it rejects with the reason. */
  export interface OperationOptions {
    readonly signal?: AbortSignal | undefined;
  }

  /** A session of the host. */
  export interface TestSession {
    readonly id: SessionId;
    /** The conversation of the session. Each operation returns after the transcript got each update before its end. */
    readonly transcript: Transcript;
    /** Send `text` as a message of the user, and wait until the session is idle again. */
    readonly sendMessage: (text: string, options?: OperationOptions) => Promise<void>;
    /**
     * Run the hook point `point` with `event`, as a turn does, and return the decision of the host. A handler sees the
     * same event as in a turn. A `continue` answer of `round.after` adds its input to the session.
     */
    readonly runHook: <K extends keyof HookEvents>(
      point: K,
      event: HookEvents[K],
      options?: OperationOptions,
    ) => Promise<HookResults[K]>;
    /** Call the tool `tool` with `args`, as a turn does. */
    readonly call: (tool: string, args: unknown, options?: OperationOptions) => Promise<TestCallResult>;
    /** The settings of the session now. */
    readonly settings: SessionSettings;
    /** Save `settings` as the settings of the session. It fails while a turn runs or input waits. */
    readonly setSettings: (settings: SessionSettings) => Promise<void>;
    /** Close the session, and stop its background jobs. Its tools and its open questions end, and its cleanups run. */
    readonly close: () => Promise<void>;
  }
}
