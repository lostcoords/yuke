// The declaration of the public module `yuke:transcript`.

/**
 * The conversation of one session as data, for a chat view or any other frontend. Give each event of `sessions.open`
 * to `apply`. The saved form of a block replaces its streamed form, so a live transcript and a reloaded one end equal.
 *
 * ```ts
 * const transcript = new Transcript();
 * const handle = await sessions.open(id, { tail: 200, onEvent: (event) => transcript.apply(event) });
 * ```
 */
declare module "yuke:transcript" {
  import type { EventsPage, Frozen, SessionHandleEvent } from "yuke:plugins";
  import type {
    Answer,
    Block,
    DisplayBlock,
    Ended,
    EventNumber,
    Input,
    InputId,
    InputKind,
    InputSource,
    InteractionId,
    InteractionRequest,
    Job,
    JobId,
    SessionSettings,
    SessionState,
    StoredEvent,
    ToolHints,
    ToolResult,
    Usage,
  } from "yuke:protocol";

  /** A message of the user or a notification of a plugin, from the commit that consumed it. */
  export type InputEntry = Frozen<{
    kind: "input";
    id: string;
    inputId: InputId;
    source: InputSource;
    inputKind: InputKind;
    /** What the user saw. */
    content: Block[];
  }>;

  /** Text of the model. `draft` is true while it streams. */
  export type TextEntry = Frozen<{ kind: "text"; id: string; text: string; refusal: boolean; draft: boolean }>;

  /**
   * One run of consecutive reasoning blocks in one model response. Readable block texts keep their content, with a
   * blank line between them. Empty or whitespace-only blocks add no text. An empty live run stays until its response
   * ends; an empty saved run without a duration has no entry. `draft` is true until the response saves. The id anchors
   * the first source block, also when that block has no text. A saved response replaces its draft with saved ids.
   *
   * `durationMs` is the time that the model spent on the blocks of the run, without the answer text that the stream
   * mixes in. It is `undefined` for a draft, for a cancelled response, and for a response saved without durations.
   */
  export type ReasoningEntry = Frozen<{
    kind: "reasoning";
    id: string;
    text: string;
    durationMs: number | undefined;
    draft: boolean;
  }>;

  /**
   * A tool call of the model.
   * - `preparing`: the model writes the answer that holds the call, until the answer saves. `name` can be empty until
   *   the call is complete.
   * - `waiting`: the call is complete. The transcript knows no run of it yet. A snapshot has no runs, so a call that
   *   runs since before the snapshot shows as `waiting`.
   * - `running`: the call runs. `output` grows.
   * - `done`: `result` holds the result. The saved result replaces the live result. It also clears `output`.
   *
   * `hints` tell how to show the call. A streamed call has the default hints, and the saved answer gives the hints of
   * its tool before the call starts. `folder` is the folder where the call ran, the start of a relative path of the
   * call. `display` is what to show in place of the result text, and it is empty for a result without one. The model
   * sees neither.
   *
   * `startedAt` is the timestamp of this client, as from `Date.now()`, when it received the `toolStarted` of a `running`
   * call. It is `undefined` in each other status. `durationMs` is the duration of a `done` call, without the hooks. It is `undefined`
   * when the call did not run.
   */
  export type ToolEntry = Frozen<{
    kind: "tool";
    id: string;
    name: string;
    arguments: string;
    status: "preparing" | "waiting" | "running" | "done";
    hints: ToolHints;
    folder: string | undefined;
    startedAt: number | undefined;
    durationMs: number | undefined;
    output: string;
    result: ToolResult | undefined;
    display: DisplayBlock[];
  }>;

  /** The model context was replaced here, for example by a compaction. The entries before it stay. */
  export type CompactionEntry = Frozen<{ kind: "compaction"; id: string }>;

  /**
   * The end of a turn, with its duration `end.durationMs`: 0 when the time is unknown. `answer` is the last saved
   * answer of the turn: the model that gave it, its usage, and its finish reason. The usage is of that answer, not of
   * the whole turn. `answer` is `undefined` for a turn without an answer, or until an older page adds the answer.
   */
  export type EndEntry = Frozen<{ kind: "end"; id: string; end: Ended; answer: Answer | undefined }>;

  /** One entry of the conversation. `id` is unique in the transcript and has no meaning beyond that. */
  export type Entry = InputEntry | TextEntry | ReasoningEntry | ToolEntry | CompactionEntry | EndEntry;

  /** An open request to the user: who asks, and the questions. */
  export type Interaction = Frozen<{ source: string; request: InteractionRequest }>;

  /** A failure of the running turn that is not its end. */
  export type TurnFailure = Frozen<
    { kind: "retryScheduled"; afterMs: number; error: string } | { kind: "roundFailed"; error: string }
  >;

  /**
   * The fold of the events of one session. A change never alters an entry: it puts a new entry object in its place.
   * A view can cache its render of an entry by the object.
   */
  export class Transcript {
    /** An empty transcript: no entries, `idle`, and no settings until the first snapshot. */
    constructor();
    /** The entries, oldest first. The array stays the same. A changed entry gets a new object in its place. */
    readonly entries: readonly Entry[];
    /** The inputs that wait for a turn, by id: the queue of the session. */
    readonly pending: ReadonlyMap<InputId, Frozen<Input>>;
    /** The open interactions, by id. */
    readonly interactions: ReadonlyMap<InteractionId, Interaction>;
    /** The running background jobs of the session, by id. A job leaves at its end. */
    readonly jobs: ReadonlyMap<JobId, Frozen<Job>>;
    get state(): SessionState;
    get settings(): Frozen<SessionSettings> | undefined;
    /** The last failure of the running turn, until its next draft or its end. */
    get failure(): TurnFailure | undefined;
    /**
     * The token counts of the last saved answer of the model. A replacement of the context, such as a compaction,
     * clears them until the next answer. An older page that loads later does not change them.
     */
    get usage(): Frozen<Usage> | undefined;
    /** The number of the first saved event that the transcript holds: the `before` of the next older page. */
    get firstEventNumber(): EventNumber | undefined;
    /** The count of saved events that the transcript holds. */
    get eventCount(): number;
    /**
     * The page of saved events that are missing between the held ones. Give the result of `sessions.events` to
     * `insert`.
     */
    get missingEvents(): EventsPage | undefined;
    /** Add one event. A snapshot starts the transcript again. */
    apply(event: SessionHandleEvent): void;
    /** Add saved events that did not come live: an older page, or the events of `missingEvents`. */
    insert(events: readonly Frozen<StoredEvent>[]): void;
    /**
     * Hold only the newest `limit` saved events, and drop the entries of the older ones. The entries of the draft, the
     * live state of each tool, and `usage` stay. `insert` of an older page adds the dropped events again.
     */
    trim(limit: number): void;
  }
}
