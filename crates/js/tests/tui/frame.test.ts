// The frame test of `yuke:test`: the real core on a grid of cells, with key specs, surfaces, resizes, and text lookups.

import { assertEquals, assertThrows, createFrame, test } from "yuke:test";
import { TextEditor, type View } from "yuke:tui";

const NO_MODIFIERS = { shift: false, alt: false, ctrl: false, super: false, hyper: false, meta: false };

test("a frame holds the cells, the styles, and the cursor that the views drew", () => {
  using frame = createFrame({ width: 6, height: 2 }, () => {
    const input: View = {
      focusable: true,
      draw: (canvas) => {
        canvas.text(0, 0, "中a", { fg: 1, bold: true });
        canvas.text(0, 1, "b", { bg: "#ff0000" });
      },
      cursor: () => ({ column: 3, row: 0, shape: "bar" }),
    };
    return {
      draw() {},
      initialFocus: input,
      layout: () => [{ view: input, rect: { column: 0, row: 0, width: 6, height: 2 } }],
    };
  });
  const red = { fg: 1, bold: true } as const;
  assertEquals(frame.frame.cells[0]?.slice(0, 4), [
    { text: "中", width: 2, style: red },
    { text: "", width: 0, style: red },
    { text: "a", width: 1, style: red },
    { text: " ", width: 1, style: {} },
  ]);
  assertEquals(frame.frame.cells[1]?.[0], { text: "b", width: 1, style: { bg: "#ff0000" } });
  assertEquals(frame.frame.cursor, { column: 3, row: 0, shape: "bar" });
});

test("a text cut at the edges of a region leaves the cells outside and gives the column after all of it", () => {
  const ends: number[] = [];
  using frame = createFrame({ width: 6, height: 2 }, () => {
    const view: View = {
      draw: (canvas) => {
        canvas.text(3, 0, "xyz");
        // The wide grapheme ends after the right edge, so no part of it shows.
        ends.push(canvas.region(0, 0, 3, 1).text(0, 0, "ab中d"));
        // The wide grapheme starts before the left edge, so its visible cell is blank.
        ends.push(canvas.region(2, 1, 2, 1).text(-1, 0, "中Z"));
        ends.push(canvas.region(0, 0, 3, 1).text(0, 1, "abc"));
      },
    };
    return { draw() {}, layout: () => [{ view, rect: { column: 0, row: 0, width: 6, height: 2 } }] };
  });
  const rows = frame.frame.cells.map((cells) => cells.map((cell) => cell.text).join(""));
  assertEquals(
    [rows, ends],
    [
      ["ab xyz", "   Z  "],
      [5, 2, 3],
    ],
  );
});

test("a view style fills its rect and is the base of each style of the view and its children", () => {
  const editor = new TextEditor({ state: { text: "e", selection: { anchor: 1, head: 1 }, spans: [] } });
  const text: View = {
    draw: (canvas) => {
      canvas.text(0, 0, "a");
      canvas.region(1, 0, 1, 1).text(0, 0, "b", { fg: 1 });
      canvas.text(2, 0, "c", { bg: 3 });
    },
  };
  const inner: View = {
    style: "demo:inner",
    draw: (canvas) => {
      canvas.text(0, 0, "d");
    },
  };
  const outside: View = {
    draw: (canvas) => {
      canvas.text(0, 0, "f");
    },
  };
  using frame = createFrame({ width: 4, height: 4 }, () => ({
    draw() {},
    layout: () => [
      {
        view: {
          style: { bg: 2 },
          draw() {},
          layout: () => [
            { view: text, rect: { column: 0, row: 0, width: 4, height: 1 } },
            { view: inner, rect: { column: 0, row: 1, width: 4, height: 1 } },
            { view: editor, rect: { column: 0, row: 2, width: 2, height: 1 } },
          ],
        },
        rect: { column: 0, row: 0, width: 4, height: 3 },
      },
      { view: outside, rect: { column: 0, row: 3, width: 4, height: 1 } },
    ],
  }));
  frame.surface("demo").tui.styles.add({ "demo:inner": { fg: 4 } });
  const cells = frame.draw().cells;
  assertEquals(cells[0]?.[0]?.style, { bg: 2 });
  assertEquals(cells[0]?.[1]?.style, { fg: 1, bg: 2 });
  assertEquals(cells[0]?.[2]?.style, { bg: 3 });
  // The fill of the view stays where no child draws.
  assertEquals(cells[0]?.[3], { text: " ", width: 1, style: { bg: 2 } });
  assertEquals(cells[1]?.[0]?.style, { fg: 4, bg: 2 });
  assertEquals(cells[1]?.[3]?.style, { fg: 4, bg: 2 });
  assertEquals(cells[2]?.[0], { text: "e", width: 1, style: { bg: 2 } });
  assertEquals(cells[2]?.[3]?.style, { bg: 2 });
  assertEquals(cells[3]?.[0], { text: "f", width: 1, style: {} });
});

test("a list of styles merges per field and a later style wins", () => {
  using frame = createFrame({ width: 4, height: 1 });
  const surface = frame.surface("demo");
  surface.tui.styles.add({ "demo:mark": { fg: 1, bold: true } });
  surface.tui.wrapRoot(() => ({
    draw: (canvas) => {
      canvas.text(0, 0, "a", ["demo:mark", { bold: false, bg: 2 }]);
    },
  }));
  assertEquals(frame.draw().cells[0]?.[0], { text: "a", width: 1, style: { fg: 1, bg: 2 } });
});

test("a dispose closes the root, so the mounts of its widgets end", () => {
  const editor = new TextEditor();
  const frame = createFrame({ width: 4, height: 1 }, () => ({
    draw() {},
    layout: () => [{ view: editor, rect: { column: 0, row: 0, width: 4, height: 1 } }],
  }));
  const signals: AbortSignal[] = [];
  frame.surface("demo").tui.widgets.addWatcher((mount) => {
    signals.push(mount.signal);
    return undefined;
  });
  frame[Symbol.dispose]();
  assertEquals(
    signals.map((signal) => signal.aborted),
    [true],
  );
});

test("the palette color bg of a theme fills each cell of the frame, and the default theme fills nothing", () => {
  using frame = createFrame({ width: 6, height: 2 }, () => ({
    draw: (canvas) => {
      canvas.text(0, 0, "ab");
    },
  }));
  const tui = frame.surface("theme").tui;
  const before = frame
    .draw()
    .cells.flat()
    .map((cell) => cell.style.bg);
  tui.styles.addTheme("dusk", { dark: { palette: { bg: 4 } } });
  tui.styles.setTheme("dusk");
  const themed = frame
    .draw()
    .cells.flat()
    .map((cell) => cell.style.bg);
  assertEquals([before.every((bg) => bg === undefined), themed], [true, Array.from({ length: 12 }, () => 4)]);
});

test("the newest title is the window title, a remover brings back the one before, and a stop leaves the shell title", () => {
  using frame = createFrame({ width: 6, height: 2 });
  const first = frame.surface("first");
  const second = frame.surface("second");
  let session = "draft";
  first.tui.setTitle(() => `yuke · ${session}`);
  const removeSecond = second.tui.setTitle(() => "second");
  const shown = [frame.draw().title];
  removeSecond();
  session = "review";
  shown.push(frame.draw().title);
  first.close();
  shown.push(frame.draw().title);

  assertEquals(shown, ["second", "yuke · review", undefined]);
});

test("an input handler sees each event before the focused editor, the newest first, and a true answer takes it", () => {
  const editor = new TextEditor();
  using frame = createFrame({ width: 10, height: 2 }, () => editor);
  const seen: string[] = [];
  const older = frame.surface("older").tui;
  const newer = frame.surface("newer").tui;
  older.addInputHandler((event) => {
    seen.push(`older ${event.type}`);
    return false;
  });
  const removeNewer = newer.addInputHandler((event) => {
    seen.push(`newer ${event.type}`);
    return event.type !== "key" || event.text !== "a";
  });
  frame.key("a");
  frame.key("b");
  frame.paste("c");
  frame.mouse({ type: "mouse", button: "left", action: "press", column: 0, row: 0, modifiers: NO_MODIFIERS });
  removeNewer();
  frame.paste("d");

  assertEquals(
    [editor.state.text, seen],
    ["ad", ["newer key", "older key", "newer key", "newer paste", "newer mouse", "older paste"]],
  );
});

test("find and at give the cell column of a text after wide and astral graphemes", () => {
  using frame = createFrame({ width: 12, height: 2 }, () => {
    const view: View = {
      draw: (canvas) => {
        canvas.text(0, 0, "\u4e2d\ud83d\ude00 ok");
        canvas.text(1, 1, "two");
      },
    };
    return { draw() {}, layout: () => [{ view, rect: { column: 0, row: 0, width: 12, height: 2 } }] };
  });
  assertEquals(
    [frame.find("ok"), frame.at("two"), frame.find("none"), frame.text(), assertThrows(() => frame.at("none"))],
    [
      { column: 5, row: 0 },
      { column: 1, row: 1 },
      undefined,
      "\u4e2d\ud83d\ude00 ok\n two",
      new Error('"none" is not on the screen:\n\u4e2d\ud83d\ude00 ok\n two'),
    ],
  );
});
