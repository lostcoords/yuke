/** `ChatSession` of the chat: the session that one chat view shows, with its transcript and its pages of history. */

import type { ChatSessionOptions } from "yuke:chat";
import { Listeners } from "yuke:internal/listeners";
import type { EventsPage, SessionHandle, Sessions } from "yuke:plugins";
import type { SessionId, SessionSettings } from "yuke:protocol";
import { Transcript } from "yuke:transcript";

/** The count of saved events that an open gets. Older events come in pages. */
const TAIL = 200;

/** The most saved events of one page of history. */
const PAGE = 100;

/** The code of the error of a request for a session that the store does not have, as `ResponseError` of the protocol. */
const SESSION_NOT_FOUND = -32_002;

/**
 * The session of one chat view, with no terminal interface: its id, its handle, its transcript, and the pages of its
 * history. It holds one handle at a time, and gives no notices: a failure rejects to the caller.
 */
export class ChatSession {
  readonly #sessions: Sessions;
  readonly #signal: AbortSignal;
  readonly #listeners = new Listeners();
  #id: SessionId | undefined;
  #handle: SessionHandle | undefined;
  #transcript = new Transcript();
  // The end of the hold of the current handle.
  #release: AbortController | undefined;
  // `leave` aborts it, so each open and each `ensure` that started before ends.
  #left = new AbortController();
  // The last open, so the next open and `ensure` wait for it.
  #opening: Promise<void> | undefined;
  // The running `ensure`, so a second call shares its first session.
  #ensuring: Promise<SessionHandle | undefined> | undefined;
  #loading = false;
  #historyError: unknown;
  // The handle of the shown session ended, and no open came after it.
  #closed = false;

  constructor(sessions: Sessions, options: ChatSessionOptions) {
    this.#sessions = sessions;
    this.#signal = options.signal;
    this.#id = options.id;
  }

  get id(): SessionId | undefined {
    return this.#id;
  }

  get handle(): SessionHandle | undefined {
    return this.#handle;
  }

  get transcript(): Transcript {
    return this.#transcript;
  }

  get historyComplete(): boolean {
    // Event 1 starts each session.
    return this.#transcript.firstEventNumber === 1;
  }

  get historyError(): unknown {
    return this.#historyError;
  }

  get closed(): boolean {
    return this.#closed;
  }

  open(id: SessionId): Promise<void> {
    const previous = this.#opening;
    const left = this.#left.signal;
    const next = (async () => {
      // One open at a time, so the last one wins. The failure of an earlier open belongs to its caller. Without an
      // earlier open, the request goes out at once.
      if (previous !== undefined) {
        await previous.then(
          () => {},
          () => {},
        );
      }
      if (this.#signal.aborted) throw this.#signal.reason;
      if (left.aborted) return;
      if (id === this.#id && this.#handle !== undefined) return;
      // The end of the owner ends the hold at once, also during the open.
      const release = new AbortController();
      const held = AbortSignal.any([release.signal, left, this.#signal]);
      // The target fills its own transcript. The snapshot comes only after a successful open, so the chat shows the
      // target from its snapshot on, and a failure before it leaves the shown session as it is.
      const transcript = new Transcript();
      let current = false;
      let handle: SessionHandle;
      try {
        handle = await this.#sessions.open(id, {
          tail: TAIL,
          signal: held,
          onEvent: (event) => {
            if (!current) {
              current = true;
              this.#show(id, transcript, release);
            }
            transcript.apply(event);
            this.#changed();
            if (transcript.missingEvents !== undefined) void this.loadOlderHistory();
          },
        });
      } catch (error) {
        release.abort();
        if (left.aborted) return;
        // An end after the snapshot, as by a close of another client, leaves the target shown without a handle.
        if (!current || this.#signal.aborted) throw error;
        this.#closed = true;
        this.#changed();
        return;
      }
      if (left.aborted) return;
      if (held.aborted) throw this.#signal.reason;
      this.#handle = handle;
      handle.signal.addEventListener(
        "abort",
        () => {
          release.abort();
          // A later open ends the handle too, and then the shown handle is another one.
          if (this.#handle !== handle) return;
          this.#handle = undefined;
          this.#closed = true;
          if (!this.#signal.aborted) this.#changed();
        },
        { once: true },
      );
      this.#changed();
    })();
    this.#opening = next;
    const done = (): void => {
      if (this.#opening === next) this.#opening = undefined;
    };
    next.then(done, done);
    return next;
  }

  ensure(settings: () => Promise<SessionSettings | undefined>): Promise<SessionHandle | undefined> {
    if (this.#ensuring !== undefined) return this.#ensuring;
    const left = this.#left.signal;
    const next = this.#ensure(settings, left).catch((error: unknown) => {
      // The failure belongs to the chat after the `leave`, so this call has only ended.
      if (left.aborted) return undefined;
      throw error;
    });
    this.#ensuring = next;
    const done = (): void => {
      if (this.#ensuring === next) this.#ensuring = undefined;
    };
    next.then(done, done);
    return next;
  }

  leave(): void {
    const shown = this.#id !== undefined;
    if (shown) this.#show(undefined, new Transcript(), undefined);
    this.#left.abort();
    this.#left = new AbortController();
    // The next open or `ensure` does not wait for one that ends.
    this.#opening = undefined;
    this.#ensuring = undefined;
    if (shown) this.#changed();
  }

  async loadOlderHistory(): Promise<void> {
    const id = this.#id;
    // Before a snapshot, the transcript has no first event and no missing events, so no page loads.
    if (id === undefined || this.#loading || this.#historyError !== undefined) return;
    const transcript = this.#transcript;
    const missing = transcript.missingEvents;
    const firstEventNumber = transcript.firstEventNumber;
    let page: EventsPage;
    if (missing !== undefined) page = { ...missing, limit: Math.min(PAGE, missing.limit) };
    else if (this.historyComplete || firstEventNumber === undefined) return;
    else page = { before: firstEventNumber, limit: PAGE };
    this.#loading = true;
    let failure: { readonly error: unknown } | undefined;
    let events: Awaited<ReturnType<Sessions["events"]>> = [];
    try {
      events = await this.#sessions.events(id, page);
    } catch (error) {
      failure = { error };
    }
    // A later open or the end of the owner makes the page stale.
    if (this.#transcript !== transcript || this.#signal.aborted) return;
    this.#loading = false;
    if (failure !== undefined) this.#historyError = failure.error;
    else transcript.insert(events);
    this.#changed();
  }

  trimHistory(): void {
    const transcript = this.#transcript;
    // A page that loads now would add the dropped events again. The slack of one page keeps a trim rare.
    if (this.#loading || transcript.eventCount <= TAIL + PAGE) return;
    transcript.trim(TAIL);
    this.#changed();
  }

  addChangeListener(listener: () => void): () => void {
    return this.#listeners.add(listener);
  }

  /** `ensure` without its shared promise. `left` aborts at the next `leave`. */
  async #ensure(
    settings: () => Promise<SessionSettings | undefined>,
    left: AbortSignal,
  ): Promise<SessionHandle | undefined> {
    for (;;) {
      while (this.#opening !== undefined) await this.#opening;
      if (this.#signal.aborted) throw this.#signal.reason;
      if (left.aborted) return undefined;
      if (this.#handle !== undefined) return this.#handle;
      const shown = this.#transcript;
      if (this.#id === undefined || !(await this.#reopen(this.#id))) {
        // The next session keeps the settings of a gone one that showed.
        const chosen = (shown.settings as SessionSettings | undefined) ?? (await settings());
        if (chosen === undefined || this.#signal.aborted || left.aborted) return undefined;
        const id = await this.#sessions.create(chosen);
        if (this.#signal.aborted || left.aborted) return undefined;
        // An open that came meanwhile wins. Nothing holds the new session, so it closes by itself.
        if (this.#opening !== undefined || this.#transcript !== shown) continue;
        await this.open(id);
      }
      if (left.aborted) return undefined;
      if (this.#handle === undefined) throw new Error(`the session ${this.#id} closed`);
      return this.#handle;
    }
  }

  /**
   * Open the shown session `id` again. `false` when it is gone and this chat knows no message of it: the store gets a
   * session with its first content, so an empty one is gone after its close.
   */
  async #reopen(id: SessionId): Promise<boolean> {
    const transcript = this.#transcript;
    try {
      await this.open(id);
      return true;
    } catch (error) {
      if (this.#signal.aborted || transcript.entries.length > 0 || transcript.pending.size > 0) throw error;
      // A draft can hold an image that the store has in the session, so another failure keeps the session.
      const gone = await this.#sessions.get(id).then(
        () => false,
        (failure: { readonly code?: unknown }) => failure.code === SESSION_NOT_FOUND,
      );
      if (!gone) throw error;
      return false;
    }
  }

  /** Switch to `id`, or to no session, and its transcript, and end the hold of the session before. */
  #show(id: SessionId | undefined, transcript: Transcript, release: AbortController | undefined): void {
    const old = this.#release;
    this.#id = id;
    this.#handle = undefined;
    this.#transcript = transcript;
    this.#release = release;
    this.#loading = false;
    this.#historyError = undefined;
    this.#closed = false;
    old?.abort();
  }

  #changed(): void {
    this.#listeners.call();
  }
}
