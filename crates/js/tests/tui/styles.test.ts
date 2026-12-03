// The styles of the core: its theme listeners, and a theme against the palette, the plugin styles, and Markdown.

import { Core } from "kvik:internal/tui/core";
import { Styles } from "kvik:internal/tui/styles";
import { createSurface } from "kvik:internal/tui/surface";
import { Markdown } from "kvik:tui";
import { addListener, announce } from "yuke:internal/facts";
import { DEFAULT_THEME } from "yuke:internal/tui/default-theme";
import { assert, assertEquals, createFrame, test } from "yuke:test";
import { fakeTerminal } from "./terminal.ts";

test("a theme listener hears each new theme and each new background until its remover runs", () => {
  const core = new Core(fakeTerminal().driver);
  const seen: unknown[] = [];
  const remove = core.addThemeListener((change) => seen.push([change.name, change.background]));
  core.styles.setTheme("nord");
  core.styles.setTheme("nord");
  core.event({ type: "background", background: "light" });
  remove();
  core.styles.setTheme("default");
  assertEquals(seen, [
    ["nord", "dark"],
    ["nord", "light"],
  ]);
});

test("a background event gives the cells the palette of the new background", () => {
  let background: "dark" | "light" = "dark";
  const core = new Core({ ...fakeTerminal().driver, background: () => background });
  core.styles.add({ title: { fg: "accent" } });
  const dark = core.styles.cell("title");
  background = "light";
  core.event({ type: "background", background });
  const styles = new Styles(
    () => true,
    () => "light",
    DEFAULT_THEME,
    () => {},
  );
  styles.add({ title: { fg: "accent" } });
  const light = styles.cell("title");
  assertEquals(core.styles.cell("title"), light);
  // The accents of the two palettes differ, so a cell of the old look cannot pass for the new one.
  assert(dark.fg !== light.fg);
});

test("the abort of a plugin that owns the active theme and listens gives that plugin no call", () => {
  const core = new Core(fakeTerminal().driver);
  core.addThemeListener((change) => announce("theme.changed", change));
  const stop = new AbortController();
  const tui = createSurface(core, "pack", stop.signal);
  const other = new AbortController();
  const seen: string[] = [];
  let own = 0;
  addListener("pack", stop.signal, "theme.changed", () => {
    own += 1;
    return tui.styles.theme;
  });
  addListener("other", other.signal, "theme.changed", (data) => seen.push(data.name));
  tui.styles.addTheme("nord", {});
  tui.styles.setTheme("nord");
  const before = own;
  stop.abort();
  other.abort();
  // The other plugin still hears that the stop brings back the default theme.
  assertEquals([own - before, seen], [0, ["nord", "default"]]);
});

test("the palette color fg of a theme reaches the plain text of a Markdown text", () => {
  using frame = createFrame({ width: 20, height: 2 });
  const tui = frame.surface("author").tui;
  const rows = new Markdown("plain **bold**").rows(20);
  tui.wrapRoot(() => ({
    draw: (canvas) => {
      let column = 0;
      for (const segment of rows[0]?.segments ?? []) column = canvas.text(column, 0, segment.text, segment.style);
    },
  }));
  tui.styles.addTheme("nord", { dark: { palette: { fg: 3 } } });
  tui.styles.setTheme("nord");
  const cells = frame.draw().cells[0];
  assertEquals([cells?.[0]?.style, cells?.[6]?.style], [{ fg: 3 }, { fg: 3, bold: true }]);
});

test("a plugin supports a theme for now, and the theme wins once it names the group", () => {
  using frame = createFrame({ width: 10, height: 2 });
  const tui = frame.surface("b").tui;
  const stop = new AbortController();
  tui.styles.add({ "b.title": { fg: 9, bold: true } });
  let undo = (): void => {};
  const look = (): void => {
    undo();
    undo = tui.styles.theme === "nord" ? tui.styles.add({ "b.title": { fg: 3 } }) : () => {};
  };
  addListener("b", stop.signal, "theme.changed", look);
  const color = (): unknown => {
    tui.wrapRoot(() => ({ draw: (canvas) => canvas.text(0, 0, "x", "b.title") }));
    return frame.draw().cells[0]?.[0]?.style;
  };
  const before = color();
  tui.styles.addTheme("nord", {});
  tui.styles.setTheme("nord");
  const supported = color();
  tui.styles.addTheme("nord", { dark: { groups: { "b.title": { fg: 5 } } } });
  const native = color();
  tui.styles.setTheme("default");
  const left = color();
  stop.abort();
  assertEquals(
    [before, supported, native, left],
    [
      { fg: 9, bold: true },
      { fg: 3, bold: true },
      { fg: 5, bold: true },
      { fg: 9, bold: true },
    ],
  );
});
