/**
 * The notices of the host and the faults of the plugins. The core draws none: a listener, such as the toasts, shows
 * them. The history serves a listener that starts late.
 */
import { Listeners } from "kvik:internal/listeners";
import type { Notice } from "yuke:tui";

/** A notice before its count: the level, the source, the text, and the fields that the host adds. */
export type NoticeFields = Omit<Notice, "count">;

/** The notices that the history keeps. */
const HISTORY = 100;

export class Notices {
  readonly #entries: Notice[] = [];
  /** Each registration is its own entry, so a disposer removes only its own one. */
  readonly #listeners = new Listeners<[Notice]>();

  /**
   * Add a notice and give it to each listener. A notice with the same fields as the last one raises its count.
   *
   * @param fields The fields of the notice.
   */
  add(fields: NoticeFields): void {
    const last = this.#entries.at(-1);
    const entries = Object.entries(fields);
    let notice: Notice;
    if (
      last !== undefined &&
      Object.keys(last).length === entries.length + 1 &&
      entries.every(([key, value]) => Reflect.get(last, key) === value)
    ) {
      notice = Object.freeze({ ...last, count: last.count + 1 });
      this.#entries[this.#entries.length - 1] = notice;
    } else {
      notice = Object.freeze({ ...fields, count: 1 });
      this.#entries.push(notice);
      if (this.#entries.length > HISTORY) this.#entries.shift();
    }
    this.#listeners.call(notice);
  }

  /** The kept notices, the oldest first. */
  list(): readonly Notice[] {
    return [...this.#entries];
  }

  /** Give each later notice to `listener`, and return the disposer. */
  addListener(listener: (notice: Notice) => void): () => void {
    return this.#listeners.add(listener);
  }
}
