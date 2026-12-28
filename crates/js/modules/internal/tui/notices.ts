/**
 * The notices of the host and the faults of the plugins. The core draws none: a listener, such as the toasts, shows
 * them. The history serves a listener that starts late.
 */
import { Listeners } from "yuke:internal/listeners";
import type { NoticeLevel, SessionId } from "yuke:protocol";
import type { Notice } from "yuke:tui";

/** The notices that the history keeps. */
const HISTORY = 100;

/** A notice that a reload keeps. A `recent` one shows again. */
export interface SavedNotice {
  readonly notice: Notice;
  /** The milliseconds since the notice came. Each runtime has its own clock. */
  readonly age: number;
  readonly recent: boolean;
}

export class Notices {
  readonly #entries: { readonly notice: Notice; readonly at: number }[] = [];
  readonly #now: () => number;
  /** Each registration is its own entry, so a disposer removes only its own one. */
  readonly #listeners = new Listeners<[Notice]>();

  /** `now` gives the time in milliseconds. */
  constructor(now: () => number) {
    this.#now = now;
  }

  /**
   * Add a notice and give it to each listener. A notice with the level, source, text, and session of the last one
   * raises its count.
   */
  add(level: NoticeLevel, source: string, text: string, sessionId?: SessionId): void {
    const last = this.#entries.at(-1)?.notice;
    let notice: Notice;
    if (
      last !== undefined &&
      last.level === level &&
      last.source === source &&
      last.text === text &&
      last.sessionId === sessionId
    ) {
      notice = Object.freeze({ ...last, count: last.count + 1 });
      this.#entries[this.#entries.length - 1] = { notice, at: this.#now() };
    } else {
      notice = Object.freeze({ level, source, text, ...(sessionId === undefined ? {} : { sessionId }), count: 1 });
      this.#entries.push({ notice, at: this.#now() });
      if (this.#entries.length > HISTORY) this.#entries.shift();
    }
    this.#listeners.call(notice);
  }

  /** The kept notices, the oldest first. */
  list(): readonly Notice[] {
    return this.#entries.map((entry) => entry.notice);
  }

  /** What a reload keeps. The notices from the time `since` on are recent. */
  save(since: number): SavedNotice[] {
    const now = this.#now();
    return this.#entries.map(({ notice, at }) => ({ notice, age: now - at, recent: at >= since }));
  }

  /** Put `saved` of the runtime before a reload in front of the history, and give each recent one to the listeners. */
  restore(saved: readonly SavedNotice[]): void {
    const now = this.#now();
    this.#entries.unshift(...saved.map(({ notice, age }) => ({ notice: Object.freeze(notice), at: now - age })));
    this.#entries.splice(0, this.#entries.length - HISTORY);
    for (const { notice, recent } of saved) if (recent) this.#listeners.call(notice);
  }

  /** Give each later notice to `listener`, and return the disposer. */
  addListener(listener: (notice: Notice) => void): () => void {
    return this.#listeners.add(listener);
  }
}
