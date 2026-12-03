/**
 * `createFrame` of `yuke:test`: the real core on a `TestScreen` instead of the terminal. Each input goes to
 * `Core.event`, and a frame follows each input. The timers of the core run on a manual clock that `advance` moves.
 */

import { TestScreen, termCreateImage, termCreateLiveImage, termUpdateLiveImage } from "kvik:internal/native";
import { announce } from "yuke:internal/facts";
import { ManualClock } from "yuke:internal/tui/clock";
import { Core } from "yuke:internal/tui/core";
import { DEFAULT_THEME } from "yuke:internal/tui/default-theme";
import { parseKeys, splitStroke } from "yuke:internal/tui/keys";
import { createMount } from "yuke:internal/tui/mount";
import { createSurface } from "yuke:internal/tui/surface";
import type { NoticeParams } from "yuke:protocol";
import type { Frame, FrameTest, TestSurface } from "yuke:test";
import type { ClipboardImage, KeyCode, KeyEvent, MouseEvent, Point, Size, Startup, ViewFactory } from "yuke:tui";

const NONE = Object.freeze({ shift: false, alt: false, ctrl: false, super: false, hyper: false, meta: false });

export function createFrame(
  size: Size,
  create?: ViewFactory,
  startup: Omit<Startup, "version"> & { readonly version?: string | undefined } = { folder: "/" },
): FrameTest {
  const shown: Startup = { ...startup, version: startup.version ?? "0.0.0" };
  let width = size.width;
  let height = size.height;
  const screen = new TestScreen(width, height);
  const copies: string[] = [];
  let title: string | undefined;
  const quits: (string | undefined)[] = [];
  let clipboard: ClipboardImage | undefined;
  const surfaces = new Set<TestSurface>();
  const clock = new ManualClock();
  const core = new Core({
    width: () => width,
    height: () => height,
    background: () => "dark",
    truecolor: () => true,
    defaultTheme: DEFAULT_THEME,
    // As `term.text`, the boundary before the native grid makes the text well formed.
    text: (column, row, text, style, left, right) => screen.text(column, row, text.toWellFormed(), style, left, right),
    fill: (column, row, fillWidth, fillHeight, style) => screen.fill(column, row, fillWidth, fillHeight, style),
    // The grid shows the placeholder cells of an image, as a terminal with kitty images gets them.
    images: () => true,
    cellPixels: () => undefined,
    // Without a display an image only reads its size, a live update resolves at once, and no terminal keeps them.
    createImage: termCreateImage,
    deleteImage: () => {},
    createLiveImage: termCreateLiveImage,
    updateLiveImage: termUpdateLiveImage,
    image: (column, row, id, columns, rows, clip) => screen.image(column, row, id, columns, rows, clip),
    cursor: (cursor) => screen.cursor(cursor),
    title: (text) => {
      title = text;
    },
    // Each input and each `advance` draws a frame after it, and `draw()` draws one on demand.
    requestFrame: () => {},
    after: clock.after,
    now: clock.now,
    copy: (text) => {
      copies.push(text);
    },
    readImage: async () => clipboard,
    quit: (text) => {
      quits.push(text);
    },
    suspend: () => {},
    reload: () => {},
    startup: () => shown,
  });
  core.addThemeListener((change) => announce("theme.changed", change));
  const root = create === undefined ? undefined : core.scene.wrapRoot("test", create);
  let frame: Frame;
  const draw = (): Frame => {
    screen.clear();
    core.draw();
    const drawn = screen.frame();
    frame = Object.freeze({
      width: drawn.width,
      height: drawn.height,
      cells: drawn.cells,
      cursor: drawn.cursor,
      title,
    });
    return frame;
  };
  draw();
  const mouse = (event: MouseEvent): void => {
    core.event(event);
    draw();
  };
  const lines = (cells: Frame["cells"]): string[] => cells.map((row) => row.map((cell) => cell.text).join(""));
  const rows = (): string[] => lines(draw().cells).map((line) => line.trimEnd());
  const text = (): string => rows().join("\n");
  const find = (search: string): Point | undefined => {
    const cells = draw().cells;
    for (const [row, line] of lines(cells).entries()) {
      const offset = line.indexOf(search);
      if (offset < 0) continue;
      // A grapheme can hold more UTF-16 units than one, and the second cell of a wide grapheme holds none.
      let end = 0;
      const column = cells[row]?.findIndex((cell) => {
        end += cell.text.length;
        return end > offset;
      });
      return { column: column as number, row };
    }
    return undefined;
  };
  return {
    quits,
    get frame(): Frame {
      return frame;
    },
    copies,
    get clipboard(): ClipboardImage | undefined {
      return clipboard;
    },
    set clipboard(image: ClipboardImage | undefined) {
      clipboard = image;
    },
    surface(name: string): TestSurface {
      const mount = createMount(() => surfaces.delete(surface));
      const surface: TestSurface = {
        close: mount.close,
        signal: mount.signal,
        tui: createSurface(core, name, mount.signal),
      };
      surfaces.add(surface);
      return surface;
    },
    draw,
    key(event: KeyEvent | string): void {
      for (const key of typeof event === "string" ? parseKeys(event).map(eventOf) : [event]) {
        core.event(key);
        draw();
      }
    },
    rows,
    text,
    find,
    at(search: string): Point {
      const point = find(search);
      if (point === undefined) throw new Error(`${JSON.stringify(search)} is not on the screen:\n${text()}`);
      return point;
    },
    mouse,
    click(column: number, row: number): void {
      mouse({ type: "mouse", column, row, button: "left", action: "press", modifiers: NONE });
      mouse({ type: "mouse", column, row, button: "left", action: "release", modifiers: NONE });
    },
    drag(from: Point, to: Point): void {
      mouse({ type: "mouse", ...from, button: "left", action: "press", modifiers: NONE });
      mouse({ type: "mouse", ...to, button: "left", action: "drag", modifiers: NONE });
      mouse({ type: "mouse", ...to, button: "left", action: "release", modifiers: NONE });
    },
    paste(text: string): void {
      core.event({ type: "paste", text });
      draw();
    },
    resize(next: Size): void {
      width = next.width;
      height = next.height;
      screen.resize(width, height);
      core.event({ type: "resize", w: width, h: height });
      draw();
    },
    start(snapshot?: string): void {
      core.event(snapshot === undefined ? { type: "start" } : { type: "start", snapshot });
      draw();
    },
    snapshot: () => core.snapshot(),
    notice(notice: NoticeParams): void {
      core.event({ type: "notice", ...notice });
      draw();
    },
    advance(ms: number): void {
      clock.advance(ms);
      draw();
    },
    [Symbol.dispose](): void {
      for (const surface of [...surfaces]) surface.close();
      root?.close();
      // The layout after the root closes ends the mounts of the widgets that left.
      core.scene.layout();
    },
  };
}

/** The key event of one stroke of `parseKeys`, without the kitty fields `shifted` and `baseLayout`. */
function eventOf(stroke: string): KeyEvent {
  const { modifiers, key: name } = splitStroke(stroke);
  const ctrl = modifiers.includes("ctrl");
  const alt = modifiers.includes("alt");
  const superKey = modifiers.includes("super");
  const character = name === "space" ? " " : [...name].length === 1 ? name : "";
  return {
    type: "key",
    code: character === "" ? (name as KeyCode) : "character",
    character,
    shifted: "",
    baseLayout: "",
    text: ctrl || alt || superKey ? "" : character,
    modifiers: { ...NONE, ctrl, alt, super: superKey, shift: modifiers.includes("shift") },
  };
}
