/**
 * The terminal of the terminal interface: the frame loop and the cell grid. `term.run` gives the loop an event
 * handler and a draw function. The loop gives each event to the handler, then draws one frame: it blanks the grid,
 * calls `draw`, and writes the changed cells. An event batch draws at once; `requestFrame` asks for a later frame. A
 * batch of only mouse motion with no button causes no frame by itself.
 * Offsets in text are UTF-16 units, as in JavaScript strings.
 */
import {
  type TermStyle,
  termBackground,
  termCopy,
  termCursor,
  termFill,
  termQuit,
  termReload,
  termRequestFrame,
  termRun,
  termSize,
  termStartup,
  termSuspend,
  termText,
  termTitle,
  termTruecolor,
} from "yuke:internal/native";
import type { SessionId } from "yuke:protocol";
import type { Cursor, KeyEvent, MouseEvent, PasteEvent, Startup } from "yuke:tui";

export type Style = TermStyle;

/** An event of the frame loop. The key and the mouse events are the public ones of `yuke:tui`. */
export type TermEvent =
  /** The first event of a runtime. After a reload, `snapshot` is the text that the old runtime gave `term.reload`. */
  | { readonly type: "start"; readonly snapshot?: string }
  | KeyEvent
  | MouseEvent
  | PasteEvent
  | { readonly type: "resize"; readonly w: number; readonly h: number }
  | { readonly type: "focus"; readonly focused: boolean }
  | { readonly type: "background"; readonly background: "dark" | "light" }
  /** A notice of the host or of a plugin. `source` is the plugin name, `console`, or `host:…`. */
  | {
      readonly type: "notice";
      readonly level: "debug" | "info" | "warn" | "error";
      readonly source: string;
      readonly text: string;
      /** The session of the notice, when it has one. */
      readonly sessionId?: SessionId | undefined;
    };

/** What `term.run` takes. */
interface Handler {
  event: (event: TermEvent) => void;
  draw: () => void;
}

export const term = {
  /** Start the frame loop. A second call in a runtime throws. The events that came earlier wait for it. */
  run(handler: Handler): void {
    const { event, draw } = handler;
    termRun(
      (value) => event.call(handler, value as TermEvent),
      () => draw.call(handler),
    );
  },
  /**
   * Ask for a frame in `delay` milliseconds. Many asks give one frame, and asked frames come at most 60 times a
   * second.
   */
  requestFrame(delay = 0): void {
    termRequestFrame(delay);
  },
  /** Blank a rectangle with `style`. The grid clips it. */
  fill(x: number, y: number, width: number, height: number, style?: Style): void {
    termFill(x, y, width, height, style);
  },
  /**
   * Write `text` on one row from the column `x`, clipped to the columns from `left` to before `right`, and return the column
   * after the whole text.
   */
  text(x: number, y: number, text: string, style: Style | undefined, left: number, right: number): number {
    return termText(x, y, text.toWellFormed(), style, left, right);
  },
  /** Show the cursor, or hide it with `undefined`. A frame starts with the cursor hidden. */
  cursor(cursor: Cursor | undefined): void {
    termCursor(cursor);
  },
  /** Show `title` as the window title from the next frame on, or the title of the shell with `undefined`. */
  title(title: string | undefined): void {
    termTitle(title?.toWellFormed());
  },
  /** Send `text` to the clipboard of the terminal with OSC 52. */
  copy(text: string): void {
    termCopy(text.toWellFormed());
  },
  /** Ask the host to quit. The host writes `text`, when there is one, after it restores the terminal. */
  quit(text?: string): void {
    termQuit(text);
  },
  /** Ask the host to give the terminal to the shell until the shell resumes yuke. A `resize` event comes after. */
  suspend(): void {
    termSuspend();
  },
  /**
   * Ask the host to load the plugins again. After a reload, a new runtime starts with `snapshot` in its start event, and
   * the current runtime stops. A failed reload keeps the current runtime and sends it a notice.
   */
  reload(snapshot: string): void {
    termReload(snapshot);
  },
  get width(): number {
    return termSize()[0];
  },
  get height(): number {
    return termSize()[1];
  },
  /** The light or dark class of the terminal background. */
  get background(): "dark" | "light" {
    return termBackground();
  },
  /** True when the terminal draws 24-bit color. */
  get truecolor(): boolean {
    return termTruecolor();
  },
  /** How the terminal interface started. Each read parses it again. */
  get startup(): Startup {
    return JSON.parse(termStartup()) as Startup;
  },
};
