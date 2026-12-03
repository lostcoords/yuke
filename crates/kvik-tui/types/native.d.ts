// The native module of the terminal interface: Rust functions for its built-in modules (crates/kvik-tui/src/term.rs).

declare module "kvik:internal/tui/native" {
  import type { Cursor } from "kvik:tui";
  import type { Frame } from "yuke:test";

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

  /** Send `value`, a JSON value, to the host. The host and its own code agree on its meaning, such as a reload. */
  export function termAskHost(value: unknown): void;

  /** The columns and the rows of the grid. */
  export function termSize(): [columns: number, rows: number];

  /** The light or dark class of the terminal background. */
  export function termBackground(): "dark" | "light";

  /** True when the terminal draws 24-bit color. */
  export function termTruecolor(): boolean;

  /** The cells of `text`, a well-formed string. */
  export function termMeasure(text: string): number;

  /** The UTF-16 offset, the UTF-16 length, and the cells of each grapheme of `text`. */
  export function termGraphemes(text: string): Int32Array;

  /** The UTF-16 length of the longest grapheme prefix of `text` that fits in `cells`. */
  export function termFit(text: string, cells: number): number;

  /** The rows of `text` at `width` cells, as `[start, end, soft]` UTF-16 triples: all, or the first `head` rows. */
  export function termWrap(text: string, width: number, head: number): Int32Array;
}
