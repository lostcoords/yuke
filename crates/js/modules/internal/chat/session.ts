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
      if (id === this.#id && this.#handle !== undefined) return;
      // The end of the owner ends the hold at once, also during the open.
      const release = new AbortController();
      const held = AbortSignal.any([release.signal, this.#signal]);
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
        // An end after the snapshot, as by a close of another client, leaves the target shown without a handle.
        if (!current || this.#signal.aborted) throw error;
        this.#closed = true;
        this.#changed();
        return;
      }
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
    const next = (async () => {
      while (this.#opening !== undefined) await this.#opening;
      if (this.#signal.aborted) throw this.#signal.reason;
      if (this.#handle !== undefined) return this.#handle;
      if (this.#id === undefined) {
        const chosen = await settings();
        if (chosen === undefined || this.#signal.aborted) return undefined;
        const id = await this.#sessions.create(chosen);
        if (this.#signal.aborted) return undefined;
        await this.open(id);
      } else {
        const closed = this.#id;
        const transcript = this.#transcript;
        try {
          await this.open(closed);
        } catch (error) {
          // The store gets a session with its first content, so an empty one can be gone after its close.
          const settings = transcript.settings;
          const empty = transcript.entries.length === 0 && transcript.pending.size === 0;
          if (!this.#closed || !empty || settings === undefined) throw error;
          const gone = await this.#sessions.get(closed).then(
            () => false,
            () => true,
          );
          if (!gone || this.#signal.aborted) throw error;
          const id = await this.#sessions.create(settings as SessionSettings);
          if (this.#signal.aborted) return undefined;
          await this.open(id);
        }
      }
      if (this.#handle === undefined) throw new Error(`the session ${this.#id} closed`);
      return this.#handle;
    })();
    this.#ensuring = next;
    const done = (): void => {
      if (this.#ensuring === next) this.#ensuring = undefined;
    };
    next.then(done, done);
    return next;
  }

  leave(): void {
    if (this.#id === undefined) return;
    this.#show(undefined, new Transcript(), undefined);
    this.#changed();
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
