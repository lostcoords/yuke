// The part of each plugin in each open session: its scope, its tools and hooks, and the runs of the hook points.

import type { TextAnswer } from "yuke:ai";
import { endsInTime, STOPPED } from "yuke:internal/closing";
import { defineTool } from "yuke:internal/define";
import { hostOperation, hostSignal, underSignal, underStop } from "yuke:internal/events";
import { failureOf, stackOf } from "yuke:internal/failure";
import {
  delivered,
  emit,
  notify,
  type Operation,
  type RoundNatives,
  removeTool,
  unregister,
} from "yuke:internal/native";
import type { Options } from "yuke:internal/plugins";
import { Stack } from "yuke:internal/stack";
import { frozen, jsonCopy, mediaCopy } from "yuke:internal/values";
import type {
  AskRequest,
  CallJobOptions,
  Cleanup,
  JobOptions,
  JobOutcome,
  JobReport,
  JobWork,
  ParsedToolCall,
  PluginSession,
  RequestHandler,
  ResultMedia,
  RoundAfterEvent,
  RoundBeforeEvent,
  RoundFailure,
  SessionContext,
  SessionHooks,
  SideRequestOptions,
  ToolAfterAnswer,
  ToolCallResult,
  WaitOptions,
} from "yuke:plugins";
import { ClientRequestError } from "yuke:plugins";
import type {
  Block,
  DisplayBlock,
  ExtensionRequestParams,
  FinishReason,
  InputKind,
  InputSource,
  NoticeLevel,
  QuestionAnswer,
  SessionSettings,
} from "yuke:protocol";
import type { ObjectSchema, Tool, ToolMedia } from "yuke:tools";

/** The handlers of each hook point, in the order of their addition. Each point of `SessionHooks` is a key. */
type HookLists = { readonly [K in keyof SessionHooks]: SessionHooks[K][] };

/** The handlers of the requests of the clients to one plugin, by the name of the request. */
type Handlers = Map<string, Stack<RequestHandler>>;

/** The part of one plugin in one open session. */
interface Scope {
  /** The name of the plugin. */
  readonly plugin: string;
  /** Set before the abort, so neither an abort listener nor a cleanup can define a tool or add a hook. */
  closed: boolean;
  readonly abort: (reason: string) => void;
  /** The ids of this scope's definitions and name removals. */
  readonly toolChanges: number[];
  /** The hook handlers of the scope. */
  readonly hooks: HookLists;
  /** The running jobs that the scope started. */
  readonly jobs: Set<ScopeJob>;
  /** The handlers of the requests of the clients. */
  readonly requests: Handlers;
  /** Remove the state that the scope shows the clients. */
  readonly removeState: () => void;
  /** Settles with the cleanup that `session` returns, or `undefined` after a failure. It never rejects. */
  settled: Promise<Cleanup | undefined>;
  /** Run `cleanup`. A failure is a notice. */
  readonly clean: (cleanup: Cleanup) => Promise<void>;
  /** Tell the user a failure of the plugin. */
  readonly report: (message: string) => void;
}

/** A running job of a scope, as the close of the session needs it. */
interface ScopeJob {
  /** Settles when the work of the job ends. */
  readonly ended: Promise<void>;
  /** End the job now. The work can still run, and its report is dropped. */
  readonly abandon: () => void;
}

/** What the native `startJob` gives. */
interface NativeJob {
  /** Settles at a stop, and at the end of the job. */
  readonly stopped: Promise<void>;
  /** Settles at a move out of the call, and at the end of the job. */
  readonly moved: Promise<void>;
  readonly stop: () => void;
  /** Whether a call still waits for the job. */
  readonly inCall: () => boolean;
  /** Show the job in the lists of its session. */
  readonly announce: () => void;
  /** End the job. It answers whether a call still waits: the call then takes the answer, and the host drops `status`. */
  readonly end: (status?: string, text?: string) => boolean;
}

/** Start a job of the plugin `plugin`. A refusal throws. */
type StartJob = (plugin: string, id: string, label: string, inCall: boolean) => NativeJob;

/** The `session` export of a loaded plugin. */
interface SessionExport {
  readonly plugin: string;
  readonly session: PluginSession<Options>;
  readonly options: Options;
}

/** The `session` export of each loaded plugin, in load order. */
const sessionExports: SessionExport[] = [];

/** The request and the scopes of each open session, by the open number of the host. */
const opens = new Map<number, { readonly request: OpenRequest; readonly scopes: Scope[] }>();

/** Ask the user `request` for the plugin `source`. The promise gives the answers, or `undefined` without them. */
type Ask = (
  source: string,
  request: { readonly kind: "questions" } & AskRequest,
) => Operation<QuestionAnswer[] | undefined>;

/**
 * Send the request `request` of the plugin `source` with the JSON value `data` to the client. The promise gives the
 * result. A failure rejects with a record `{ code?, message, data? }`. A cancel rejects with `{ cancelled: true }`.
 */
type SendRequest = (source: string, request: string, data: unknown) => Operation<unknown>;

/** Answers the requests of the plugins in place of the client: the `onClientRequest` of `createHost` in a test. */
let responder: ((request: ExtensionRequestParams) => Operation<unknown>) | undefined;

/** Answer the requests of the plugins with `respond`, which gives what the native gives. `undefined` restores it. */
export function setResponder(respond: typeof responder): void {
  responder = respond;
}

/**
 * What `openSession` gets: the open number of the host, the id of the session, its workspace folder, and the natives
 * of the session.
 */
interface OpenRequest {
  readonly open: number;
  readonly sessionId: string;
  readonly parent: string | undefined;
  readonly folder: string;
  readonly ask: Ask;
  readonly request: SendRequest;
  /** The settings of the session now. */
  readonly settings: () => SessionSettings;
  /** Show the clients the state of `plugin`. `null` removes it. */
  readonly setClientState: (plugin: string, state: unknown) => void;
  readonly startJob: StartJob;
}

/**
 * Start `session(s)` of each loaded plugin for the session of `request`. Each call starts before any of them settles.
 * The open does not wait for them; `waitForPlugins(open)` does.
 */
export function openSession(request: OpenRequest): void {
  opens.set(request.open, { request, scopes: sessionExports.map((entry) => start(request, entry)) });
}

/** Keep the `session` export of a plugin that loaded, and start it in each open session. */
export function addSessionExport(entry: SessionExport): void {
  sessionExports.push(entry);
  for (const state of opens.values()) state.scopes.push(start(state.request, entry));
}

/** Settles when `session` of each plugin of the open session `open` settles. It never rejects. */
export async function waitForPlugins(open: number): Promise<void> {
  await Promise.all(opens.get(open)?.scopes.map((scope) => scope.settled) ?? []);
}

/** The handlers of each plugin for the whole process, by the name of the plugin. */
const processRequests = new Map<string, Handlers>();

/** Let `handler` answer `request` in `handlers`. Its remover brings back the handler before it. */
function setHandler(handlers: Handlers, request: string, handler: RequestHandler): () => void {
  const stack = handlers.get(request) ?? new Stack<RequestHandler>();
  handlers.set(request, stack);
  const remove = stack.add(handler);
  return () => void remove();
}

/** Let `handler` of the plugin `plugin` answer `request` for the whole process, until `signal` aborts. */
export function setProcessHandler(
  plugin: string,
  signal: AbortSignal,
  request: string,
  handler: RequestHandler,
): () => void {
  if (signal.aborted) throw new TypeError(`plugin ${plugin} sets a request handler after its end`);
  let handlers = processRequests.get(plugin);
  if (handlers === undefined) {
    handlers = new Map();
    processRequests.set(plugin, handlers);
    signal.addEventListener("abort", () => processRequests.delete(plugin), { once: true });
  }
  return setHandler(handlers, request, handler);
}

/** What `startExtensionRequest` gets. `open` is `undefined` for the whole process. */
interface ExtensionCall {
  readonly open: number | undefined;
  readonly extension: string;
  readonly request: string;
  readonly data: unknown;
}

/** The answer to a request of a client, as the host reads it. */
type ExtensionReply =
  | { readonly kind: "result"; readonly value: unknown }
  | { readonly kind: "unknown" }
  | { readonly kind: "failed"; readonly text: string };

/** Run the handler of a plugin for the request of a client. The wait for `session` of the plugins comes first. */
export function startExtensionRequest(call: ExtensionCall): Operation<ExtensionReply> {
  const { open, extension, request, data } = call;
  return hostOperation(async (signal) => {
    if (open !== undefined) await waitForPlugins(open);
    const scope = open === undefined ? undefined : opens.get(open)?.scopes.find((known) => known.plugin === extension);
    const handlers = open === undefined ? processRequests.get(extension) : scope?.requests;
    const handler = handlers?.get(request)?.top();
    if (handler === undefined || scope?.closed === true) return { kind: "unknown" };
    try {
      return { kind: "result", value: jsonCopy((await handler(frozen(data), Object.freeze({ signal }))) ?? null) };
    } catch (error) {
      // The client shows the text to a user, so it gets no frames.
      return { kind: "failed", text: error instanceof Error ? error.message : String(error) };
    }
  }, "the client cancelled the request");
}

/** One system prompt section, as the host gives it and reads it. */
interface Section {
  readonly key: string;
  readonly text: string;
}

/** What `startPromptBuild` gets. */
interface PromptBuildRequest {
  readonly open: number;
  readonly sections: readonly Section[];
}

/** The abort message of a hook run at a cancel. */
const TURN_CANCELLED = "the turn was cancelled";

/**
 * Start the `prompt.build` handlers of the open session `open` on `sections`. Each handler gets the sections of the
 * answer before it. The answer is the sections after the last handler, and `sections` for a closed session.
 */
export function startPromptBuild(request: PromptBuildRequest): Operation<Section[]> {
  const { open, sections } = request;
  return hostOperation(async (signal) => {
    let current: Readonly<Record<string, string>> = Object.freeze(
      Object.fromEntries(sections.map((section) => [section.key, section.text])),
    );
    await runHandlers(
      open,
      "prompt.build",
      (handler) => handler(Object.freeze({ sections: current, signal })),
      (answer) => {
        current = Object.freeze({ ...answer.sections });
        return false;
      },
    );
    return Object.entries(current).map((entry) => {
      const [key, text] = entry;
      return { key, text };
    });
  }, TURN_CANCELLED);
}

/** What `startToolBefore` gets. The host gives the arguments of the call as their parsed JSON. */
interface ToolBeforeRequest {
  readonly open: number;
  readonly call: ParsedToolCall;
}

/**
 * Start the `tool.before` handlers of the open session `open` on `call`. The answer is the reason of the first denial,
 * or `undefined` when the call runs. A closed session denies nothing.
 */
export function startToolBefore(request: ToolBeforeRequest): Operation<string | undefined> {
  const { open, call } = request;
  return hostOperation(async (signal) => {
    const event = Object.freeze({ call: frozen(call), signal });
    let reason: string | undefined;
    await runHandlers(
      open,
      "tool.before",
      (handler) => handler(event),
      (answer) => {
        reason = answer.deny;
        return true;
      },
    );
    return reason;
  }, TURN_CANCELLED);
}

/** What `startInputBefore` gets. */
interface InputBeforeRequest {
  readonly open: number;
  readonly sessionId: string;
  readonly source: InputSource;
  readonly kind: InputKind;
  readonly blocks: readonly Block[];
}

/**
 * Start the `input.before` handlers of the open session `open` for one input. The answer is `undefined` for no change,
 * `{ blocks }` for new blocks, or `{ blocks: undefined }` for a removal. A failed handler removes the input and sends a
 * notice.
 */
export function startInputBefore(
  request: InputBeforeRequest,
): Operation<{ blocks: readonly (Block | ToolMedia)[] | undefined } | undefined> {
  const { open, sessionId, source, kind, blocks } = request;
  return hostOperation(async (signal) => {
    let current: readonly (Block | ToolMedia)[] = blocks;
    let replaced = false;
    let removed = false;
    try {
      await runHandlers(
        open,
        "input.before",
        (handler) => handler(Object.freeze({ source: frozen(source), kind, blocks: frozen(current), signal })),
        (answer, plugin) => {
          if (answer.deny !== undefined) {
            notify(plugin, "warn", `The plugin denied the input: ${answer.deny}`, sessionId);
            removed = true;
            return true;
          }
          if (answer.handled !== undefined) {
            removed = true;
            return true;
          }
          current = answer.replace.blocks.map((item) => ("kind" in item ? jsonCopy(item) : mediaCopy(item)));
          replaced = true;
          return false;
        },
      );
    } catch (error) {
      // The handlers fail only with the error of `hookFailure`.
      notify("host:plugins", "error", (error as Error).message, sessionId);
      return { blocks: undefined };
    }
    if (removed) return { blocks: undefined };
    return replaced ? { blocks: current } : undefined;
  }, TURN_CANCELLED);
}

/** What `startRoundBefore` gets: the facts of a round. A Rust `None` crosses as `undefined`. */
interface RoundFacts {
  readonly open: number;
  readonly contextWindow: number | undefined;
  readonly inputTokens: number | undefined;
  /** The estimated input tokens of the context before the round. It adds to `inputTokens` when that count is set. */
  readonly contextTokens: number;
  readonly blocks: number;
  readonly round: RoundNatives;
}

/** What `startRoundRetry` gets: the facts of the round, and why it failed. */
interface RoundRetryRequest {
  readonly facts: RoundFacts;
  readonly failure: RoundFailure;
  readonly retries: number;
}

/** The hook points whose handlers plan a round. */
type RoundPoint = "round.before" | "round.retry";

/** The event of a handler of `K`. */
type EventOf<K extends RoundPoint> = Parameters<SessionHooks[K]>[0];

/**
 * The plan of the `round.before` or the `round.retry` handlers as the host reads it. Each part names the plugin of its
 * last change.
 */
interface RoundBeforePlan {
  replace?: { readonly plugin: string; readonly head: readonly Block[]; readonly keep: number };
  model?: { readonly plugin: string; readonly provider: string; readonly model: string };
  settings?: { readonly plugin: string; readonly changes: Readonly<Record<string, unknown>> };
}

/** Send the side request of `round` for a handler that sees `head`, then the last `kept` blocks of the round. */
async function sideRequest(
  round: RoundNatives,
  head: readonly Block[],
  kept: number,
  options: SideRequestOptions,
): Promise<TextAnswer> {
  const { prompt, blockCount: blocks = head.length + kept, maxOutputTokens, signal } = options;
  const request = { head, kept, blocks, prompt, maxOutputTokens };
  return Object.freeze(await underStop(signal, () => round.sideRequest(request)));
}

/** Start the `round.before` handlers of the open session `open` before one round, as `startRoundPlan` says. */
export function startRoundBefore(facts: RoundFacts): Operation<RoundBeforePlan | undefined> {
  return startRoundPlan("round.before", facts, {});
}

/** Start the `round.retry` handlers of the open session `open` after a failed round, as `startRoundPlan` says. */
export function startRoundRetry(request: RoundRetryRequest): Operation<RoundBeforePlan | undefined> {
  const failure = Object.freeze({ ...request.failure });
  return startRoundPlan("round.retry", request.facts, { failure, retries: request.retries });
}

/**
 * Start the handlers of `point` of the open session of `facts`. Each handler gets the facts of the round, `more`, and the
 * context after the replacements before it. The answer is the plan of all handlers, or `undefined` when no handler
 * answered.
 */
function startRoundPlan<K extends RoundPoint>(
  point: K,
  facts: RoundFacts,
  more: Omit<EventOf<K>, keyof RoundBeforeEvent>,
): Operation<RoundBeforePlan | undefined> {
  const { open, contextWindow, inputTokens, contextTokens, blocks, round } = facts;
  return hostOperation(async (signal) => {
    // The replacements so far make the context `head`, then the last `kept` blocks of the context before the round.
    let head: readonly Block[] = [];
    let kept = blocks;
    const plan: RoundBeforePlan = {};
    let answered = false;
    await runHandlers(
      open,
      point,
      (handler) => {
        // The event shows the context that this handler sees, also after the answers of the later handlers.
        const seen = { head, kept };
        const tokens = () => round.tokens(seen.head, seen.kept);
        // `inputTokens` counts the old context, so after a replacement only the estimate of each block holds.
        const replaced = seen.head.length > 0 || seen.kept !== blocks;
        const event = Object.freeze({
          ...more,
          ...(contextWindow === undefined ? {} : { contextWindow }),
          ...(inputTokens === undefined ? {} : { inputTokens }),
          contextTokens: replaced ? tokens().reduce((sum, count) => sum + count, 0) : contextTokens,
          blockCount: seen.head.length + seen.kept,
          blockTokens: tokens,
          blocks: () => {
            const before = round.context();
            return [...seen.head, ...before.slice(before.length - seen.kept)];
          },
          sideRequest: (options: SideRequestOptions) => sideRequest(round, seen.head, seen.kept, options),
          signal,
        }) as EventOf<K>;
        return (handler as (event: EventOf<K>) => ReturnType<SessionHooks[K]>)(event);
      },
      (answer, plugin) => {
        if (answer.replace !== undefined) {
          const keep = answer.replace.keep;
          const given = answer.replace.head;
          // A keep past the kept blocks also keeps the end of the earlier head.
          const keeps = Math.min(keep, head.length + kept);
          head = keeps <= kept ? given : [...given, ...head.slice(head.length - (keeps - kept))];
          kept = Math.min(kept, keeps);
          plan.replace = { plugin, head, keep: kept };
        }
        if (answer.model !== undefined) {
          plan.model = { plugin, provider: answer.model.provider, model: answer.model.model };
        }
        if (answer.settings !== undefined) {
          plan.settings = {
            plugin,
            changes: { ...plan.settings?.changes, ...answer.settings },
          };
        }
        answered = true;
        return false;
      },
    );
    return answered ? plan : undefined;
  }, TURN_CANCELLED);
}

/** What `startRoundAfter` gets. */
interface RoundAfterRequest {
  readonly open: number;
  readonly text: string;
  /** `undefined` after a tool round: a Rust `None` crosses as `undefined`. */
  readonly finishReason: FinishReason | undefined;
  readonly continues: number;
}

/**
 * Start the `round.after` handlers of the open session `open` after one round. The answer is the first answer of a
 * handler, with the plugin that sent a `continue`, or `undefined` when no handler answered.
 */
export function startRoundAfter(request: RoundAfterRequest): Operation<RoundDecision | undefined> {
  const { open, text, finishReason, continues } = request;
  return hostOperation(async (signal) => {
    const event: RoundAfterEvent = Object.freeze({
      text,
      ...(finishReason === undefined ? {} : { finishReason }),
      continues,
      signal,
    });
    let decision: RoundDecision | undefined;
    await runHandlers(
      open,
      "round.after",
      (handler) => handler(event),
      (answer, plugin) => {
        decision = answer.stop === true ? { stop: true } : { continue: answer.continue, plugin };
        return true;
      },
    );
    return decision;
  }, TURN_CANCELLED);
}

/** What the host reads of a `round.after` answer: a stop, or the text of a continue and the plugin that sent it. */
type RoundDecision = { readonly stop: true } | { readonly continue: string; readonly plugin: string };

/** A media item of a changed result as the host reads it: the index of an original item, or a new item. */
type ChangedMedia = number | ToolMedia;

/** The result after the `tool.after` handlers, as the host reads it. */
interface ChangedResult {
  readonly text: string;
  readonly isError: boolean;
  readonly media: readonly ChangedMedia[];
  readonly display: readonly DisplayBlock[];
}

/** What `startToolAfter` gets: the call as for `startToolBefore`, and its result with each media item as its facts. */
interface ToolAfterRequest {
  readonly open: number;
  readonly call: ParsedToolCall;
  readonly result: {
    readonly text: string;
    readonly isError: boolean;
    readonly media: readonly { readonly mimeType: string; readonly size: number }[];
    readonly display: readonly DisplayBlock[];
  };
}

/**
 * Start the `tool.after` handlers of the open session `open` on the result of `call`. The answer is the result after
 * the last handler, or `undefined` when no handler answered.
 */
export function startToolAfter(request: ToolAfterRequest): Operation<ChangedResult | undefined> {
  const { open, call, result: given } = request;
  return hostOperation(async (signal) => {
    frozen(call);
    // The index is the id, and a kept item crosses back to the host as its index.
    const originals: readonly ResultMedia[] = given.media.map((item, index) =>
      Object.freeze({ id: String(index), mimeType: item.mimeType, size: item.size }),
    );
    let result: ToolCallResult = Object.freeze({
      text: given.text,
      isError: given.isError,
      media: Object.freeze(originals),
      display: frozen(given.display),
    });
    let answered = false;
    await runHandlers(
      open,
      "tool.after",
      (handler) => handler(Object.freeze({ call, result, signal })),
      (answer) => {
        result = applied(result, answer, originals);
        answered = true;
        return false;
      },
    );
    if (!answered) return undefined;
    return {
      text: result.text,
      isError: result.isError,
      media: result.media.map((item) => {
        const index = originals.indexOf(item as ResultMedia);
        return index === -1 ? (item as ToolMedia) : index;
      }),
      display: result.display,
    };
  }, TURN_CANCELLED);
}

/**
 * Run the `point` handlers of the open session `open` in plugin order, then in the order of their addition, after
 * `session` of each plugin settles. `call` runs one handler. `take` gets each answer that is not `undefined`, and a
 * `true` from it ends the run. A throw of either names the point and the plugin, so a failed handler throws. A closed
 * session runs no handler and answers nothing, and a close during a handler ends the run without its answer. The
 * `cancel` of each `start*` operation aborts the signal that its handlers get.
 */
async function runHandlers<K extends keyof SessionHooks>(
  open: number,
  point: K,
  call: (handler: SessionHooks[K]) => ReturnType<SessionHooks[K]>,
  take: (answer: NonNullable<Awaited<ReturnType<SessionHooks[K]>>>, plugin: string) => boolean,
): Promise<void> {
  const state = opens.get(open);
  if (state === undefined) return;
  await waitForPlugins(open);
  // One copy of every list at the start, so an addition or a removal during the run changes only the next run.
  const lists = state.scopes.map((scope) => ({ scope, handlers: [...scope.hooks[point]] as SessionHooks[K][] }));
  for (const { scope, handlers } of lists) {
    for (const handler of handlers) {
      if (scope.closed) break;
      try {
        const answer = await call(handler);
        // A close during the wait ends the turn, so the answer of the closed scope no longer counts.
        if (scope.closed) return;
        if (answer !== undefined && take(answer, scope.plugin)) return;
      } catch (error) {
        throw hookFailure(point, scope.plugin, error);
      }
    }
  }
}

/** `result` after the `tool.after` answer `answer`. An item of `originals` stays as it is. */
function applied(result: ToolCallResult, answer: ToolAfterAnswer, originals: readonly ResultMedia[]): ToolCallResult {
  return Object.freeze({
    text: answer.text ?? result.text,
    isError: answer.isError ?? result.isError,
    media:
      answer.media === undefined
        ? result.media
        : Object.freeze(
            answer.media.map((item) =>
              item.id !== undefined
                ? (originals.find((original) => original.id === item.id) as ResultMedia)
                : Object.freeze(mediaCopy(item)),
            ),
          ),
    display: answer.display === undefined ? result.display : frozen(answer.display.map((block) => ({ ...block }))),
  });
}

/** The error of a `point` handler of `plugin` that failed with `error`. It keeps the stack of `error`. */
function hookFailure(point: string, plugin: string, error: unknown): Error {
  const failure = new Error(`${point} of plugin ${plugin} failed: ${String(error)}`);
  // The stack of the host code tells the author nothing.
  const stack = stackOf(error);
  if (stack !== undefined) failure.stack = stack;
  else delete failure.stack;
  return failure;
}

/**
 * Close the open session `open`: mark each scope closed, abort each signal, which stops each job, await each cleanup, and
 * await the work of each job. A plugin that ignores the abort has the time limit of `endsInTime`. A cleanup that fails or takes
 * too long gives a notice. A second close waits for the first.
 */
export function closeSession(open: number): Promise<void> {
  const running = closes.get(open);
  if (running !== undefined) return running;
  const close = endSession(open).finally(() => closes.delete(open));
  closes.set(open, close);
  return close;
}

/** The close of each session that closes now, by the open number of the host. */
const closes = new Map<number, Promise<void>>();

async function endSession(open: number): Promise<void> {
  const state = opens.get(open);
  if (state === undefined) return;
  opens.delete(open);
  for (const scope of state.scopes) scope.closed = true;
  for (const scope of state.scopes) scope.removeState();
  await Promise.all(
    state.scopes.map(async (scope) => {
      const inTime = await endsInTime(async () => {
        scope.abort("the session closed");
        const cleanup = await scope.settled;
        if (cleanup !== undefined) await scope.clean(cleanup);
        // The work of a job can use what the cleanup leaves, so the close waits for it.
        await Promise.all([...scope.jobs].map((job) => job.ended));
      });
      if (inTime) return;
      scope.report(`The work of the plugin in the session ${STOPPED}`);
      for (const job of [...scope.jobs]) job.abandon();
    }),
  );
}

/** The value that a failed request rejects with, from the record of the native, or `error` as it is. */
function requestFailureOf(error: unknown, signal: AbortSignal): unknown {
  if (typeof error !== "object" || error === null || error instanceof Error) return error;
  const record = error as Readonly<Record<string, unknown>>;
  if (record.cancelled === true) return signal.reason;
  const message = record.message as string;
  if (typeof record.code !== "number") return new Error(message);
  return new ClientRequestError(message, { code: record.code, data: record.data });
}

/** Run `session(s)` of the plugin of `entry` in its own scope, for the session of `opened`. */
function start(opened: OpenRequest, entry: SessionExport): Scope {
  // `request` of the open is the native that sends a request, and `sendClientRequest` names its own `request`.
  const { open, sessionId, parent, folder, ask, request: send, settings, setClientState, startJob } = opened;
  const { plugin, session, options } = entry;
  const { signal, abort } = hostSignal();
  // The end of the scope and an abort of `stop` end a wait of the plugin.
  const endedBy = (stop: AbortSignal | undefined): AbortSignal => {
    return stop === undefined ? signal : AbortSignal.any([signal, stop]);
  };
  const report = (message: string): void => notify(plugin, "error", message, sessionId);
  const clean = async (cleanup: Cleanup): Promise<void> => {
    try {
      await cleanup();
    } catch (error) {
      report(`The cleanup of the session failed: ${failureOf(error)}`);
    }
  };
  const scope: Scope = {
    plugin,
    closed: false,
    abort,
    report,
    toolChanges: [],
    jobs: new Set(),
    requests: new Map(),
    removeState: () => setClientState(plugin, null),
    hooks: {
      "input.before": [],
      "round.before": [],
      "round.retry": [],
      "prompt.build": [],
      "tool.before": [],
      "tool.after": [],
      "round.after": [],
    },
    settled: Promise.resolve(undefined),
    clean,
  };
  /**
   * Run `work` as a job of the scope. With `call`, the signal of a tool call, the call waits for the job until a background
   * request moves it. The native job decides where the end of `work` goes, so a move and an end cannot both answer.
   */
  const runJob = async (job: CallJobOptions, work: JobWork, call: AbortSignal | undefined): Promise<JobOutcome> => {
    if (scope.closed) throw new TypeError(`plugin ${plugin} starts a job after the end of its session`);
    const id = job.id;
    const native = startJob(plugin, id, job.label, call !== undefined);
    const stopped = new AbortController();
    const stop = (): void => {
      // The host hears of the stop first, so it drops a report that the abort brings.
      native.stop();
      stopped.abort(new Error("the job stopped"));
    };
    // The end of a call aborts its signal, so a cancel counts only while the call waits.
    const cancel = (): void => {
      if (!native.inCall()) return;
      stop();
      // Else the work would hold its id, and the close of the session.
      void endsInTime(() => workEnded.promise).then((inTime) => {
        if (!inTime) finish(undefined, { error: new Error(`The work of the job ${STOPPED}`) });
      });
    };
    const outcome = Promise.withResolvers<JobOutcome>();
    let ended = false;
    const finish = (report: JobReport | undefined, failure?: { readonly error: unknown }): void => {
      if (ended) return;
      ended = true;
      signal.removeEventListener("abort", stop);
      call?.removeEventListener("abort", cancel);
      scope.jobs.delete(running);
      workEnded.resolve();
      if (!native.end(report?.status, report?.text)) outcome.resolve({ kind: "background", id });
      else if (failure !== undefined) outcome.reject(failure.error);
      else outcome.resolve({ kind: "completed", report });
    };
    const workEnded = Promise.withResolvers<void>();
    const running: ScopeJob = { ended: workEnded.promise, abandon: () => finish(undefined) };
    scope.jobs.add(running);
    signal.addEventListener("abort", stop, { once: true });
    call?.addEventListener("abort", cancel, { once: true });
    if (call?.aborted === true) cancel();
    void native.stopped.then(() => {
      if (!ended) stop();
    });
    if (call === undefined) {
      outcome.resolve({ kind: "background", id });
    } else {
      void native.moved.then(() => {
        if (ended) return;
        native.announce();
        outcome.resolve({ kind: "background", id });
      });
    }
    void (async () => work(stopped.signal))().then(
      (report) => finish(report ?? undefined),
      (error: unknown) => finish({ status: "failed", text: failureOf(error) }, { error }),
    );
    const answer = await outcome.promise;
    // The plugin finds a listed job in `jobs()` of its handles.
    if (answer.kind === "background") await delivered();
    return answer;
  };
  const s: SessionContext<Options> = {
    sessionId,
    parent,
    folder,
    get settings(): SessionSettings {
      return frozen(settings());
    },
    options,
    signal,
    tools: {
      add<const S extends ObjectSchema>(tool: Tool<S>): () => void {
        if (scope.closed) throw new TypeError(`plugin ${plugin} defines a tool after the end of its session`);
        const registration = defineTool(tool, { open, plugin }, (call) => ({
          run: (job, work) => runJob(job, work, job.background === true ? undefined : call),
        }));
        scope.toolChanges.push(registration.id);
        if (registration.replaced !== undefined) {
          notify(
            plugin,
            "info",
            `Tool "${tool.name}" from "${registration.replaced}" was replaced by "${plugin}".`,
            sessionId,
          );
        }
        return () => unregister([registration.id]);
      },
      remove(name: string): () => void {
        if (scope.closed) throw new TypeError(`plugin ${plugin} removes a tool after the end of its session`);
        const id = removeTool({ open, plugin }, name);
        scope.toolChanges.push(id);
        return () => unregister([id]);
      },
    },
    jobs: {
      async start(job: JobOptions, work: JobWork): Promise<void> {
        await runJob(job, work, undefined);
      },
    },
    addHook<K extends keyof SessionHooks>(point: K, handler: SessionHooks[K]): () => void {
      if (scope.closed) throw new TypeError(`plugin ${plugin} adds a hook after the end of its session`);
      const handlers: SessionHooks[K][] = scope.hooks[point];
      handlers.push(handler);
      let added = true;
      // A handler can be in the list twice, so each remover removes one entry once.
      return () => {
        if (!added) return;
        added = false;
        handlers.splice(handlers.indexOf(handler), 1);
      };
    },
    notify(level: NoticeLevel, message: string): void {
      notify(plugin, level, message, sessionId);
    },
    sendClientEvent(event: string, data?: unknown): void {
      emit(plugin, event, data ?? null, sessionId);
    },
    setClientState(state: unknown): void {
      if (scope.closed) throw new TypeError(`plugin ${plugin} sets a state after the end of its session`);
      setClientState(plugin, state ?? null);
    },
    setRequestHandler(request: string, handler: RequestHandler): () => void {
      if (scope.closed) throw new TypeError(`plugin ${plugin} sets a request handler after the end of its session`);
      return setHandler(scope.requests, request, handler);
    },
    async sendClientRequest(request: string, data?: unknown, options?: WaitOptions): Promise<unknown> {
      const ended = endedBy(options?.signal);
      const start = (): Operation<unknown> =>
        responder === undefined
          ? send(plugin, request, data ?? null)
          : responder(
              // A copy, so the responder cannot change the data of the plugin.
              Object.freeze({ sessionId, extension: plugin, request, data: jsonCopy(data ?? null) }),
            );
      try {
        return await underSignal(ended, start);
      } catch (error) {
        throw requestFailureOf(error, ended);
      }
    },
    async ask(request: AskRequest, options?: WaitOptions): Promise<QuestionAnswer[] | undefined> {
      const questions = request.questions;
      const ended = endedBy(options?.signal);
      // An ended wait closes the request, and the request answers `undefined`.
      if (ended.aborted) return undefined;
      return await underSignal(ended, () => ask(plugin, { kind: "questions", questions: [...questions] }));
    },
  };
  scope.settled = (async () => {
    try {
      return await session(s);
    } catch (error) {
      // The close owns the scope, so a failure after the close needs no rollback.
      if (scope.closed) return undefined;
      scope.closed = true;
      unregister(scope.toolChanges);
      scope.removeState();
      abort(`session of plugin ${plugin} failed`);
      report(`The session setup failed, and its tools and hooks are gone: ${failureOf(error)}`);
      return undefined;
    }
  })();
  return scope;
}
