// The registries of the core of the terminal interface: the keys, the keymap, the commands, the styles, and the
// notices.

import { ManualClock } from "kvik:internal/tui/clock";
import { Commands } from "kvik:internal/tui/commands";
import { Keymap } from "kvik:internal/tui/keymap";
import { Notices } from "kvik:internal/tui/notices";
import { Styles } from "kvik:internal/tui/styles";
import { type Command, parseKeys, strokeOf } from "kvik:tui";
import { DEFAULT_THEME } from "yuke:internal/tui/default-theme";
import { assert, assertEquals, assertThrows, test, waitForSettled } from "yuke:test";
import { key, named } from "./terminal.ts";

/** The wait of a sequence for its next stroke. */
const WAIT_MS = 1000;

const ROOT = ["global", "root"];

/**
 * Commands and a keymap that record what they do. `ran` holds the name of each run, or the name and the args.
 * `faults` holds the text of each fault. `clock` times the keymap.
 */
function bench() {
  const clock = new ManualClock();
  const ran: unknown[] = [];
  const faults: string[] = [];
  const commands = new Commands(
    (_name, text) => {
      faults.push(text);
    },
    () => {},
  );
  return {
    ran,
    faults,
    commands,
    clock,
    keymap: new Keymap(commands, () => {}, clock.after),
    /** Add the command `name` that records its run. `extra` adds or replaces fields. */
    add: (name: string, extra: Partial<Command> = {}) =>
      commands.add({
        name,
        run: (args) => {
          ran.push(args === undefined ? name : [name, args]);
        },
        ...extra,
      }),
  };
}

test("a spec and an event fold to the same stroke", () => {
  const specs = [
    "G",
    "shift+g",
    "ctrl+shift+A",
    "?",
    "ctrl+space",
    "shift+space",
    "ctrl++",
    "+",
    "shift+tab",
    " ctrl+x   ctrl+s ",
    "alt+super+f35",
    "esc",
  ];
  assertEquals(
    specs.map((spec) => parseKeys(spec)),
    [
      ["G"],
      ["G"],
      ["ctrl+a"],
      ["?"],
      ["ctrl+space"],
      ["space"],
      ["ctrl++"],
      ["+"],
      ["shift+tab"],
      ["ctrl+x", "ctrl+s"],
      ["alt+super+f35"],
      ["esc"],
    ],
  );
  const events = [
    key("g", { shift: true }, { shifted: "G" }),
    key("g", { shift: true }),
    key("A", { ctrl: true, shift: true }),
    key("/", { shift: true }, { shifted: "?" }),
    key(" ", { ctrl: true }),
    key(" ", { shift: true }),
    key("+", { ctrl: true }),
    named("tab", { shift: true }),
    named("esc"),
    named("unknown"),
    key(""),
    key("с", { ctrl: true }, { baseLayout: "c" }),
    key("x", { hyper: true }),
    key("x", { meta: true }),
  ];
  // The Cyrillic key keeps its own stroke: a binding matches the typed key only. Hyper and meta take no binding.
  assertEquals(
    events.map((event) => strokeOf(event)),
    ["G", "G", "ctrl+a", "?", "ctrl+space", "space", "ctrl++", "shift+tab", "esc", "", "", "ctrl+с", "", ""],
  );
});

test("a spec that names no key throws", () => {
  for (const spec of ["", "   ", "ctrl+", "hyper+a", "enterr", "+a", "a+", "shift+1", "shift++"]) {
    assert(assertThrows(() => parseKeys(spec)) instanceof TypeError, `'${spec}' throws a TypeError`);
  }
  assertEquals(parseKeys("ctrl+a"), ["ctrl+a"]);
});

test("the deepest active atom wins then the newest binding", () => {
  const keys = bench();
  for (const name of ["older", "newer", "list", "global"]) keys.add(name);
  // The deepest binding is the oldest, so only its depth makes it win.
  keys.keymap.add("ctrl+k", "list", { in: "list" });
  keys.keymap.add("ctrl+k", "older");
  keys.keymap.add("ctrl+k", "newer");
  keys.keymap.add("ctrl+g", "global", { in: "global" });
  const taken = [
    keys.keymap.key(key("k", { ctrl: true }), ROOT),
    keys.keymap.key(key("k", { ctrl: true }), [...ROOT, "list"]),
    keys.keymap.key(key("k", { ctrl: true }), ["global", "overlay"]),
    keys.keymap.key(key("g", { ctrl: true }), ["global", "overlay"]),
  ];
  assertEquals(keys.ran, ["newer", "list", "global"]);
  assertEquals(taken, [true, true, false, true]);
});

test("a disabled command passes its key on and at last to the view", () => {
  const keys = bench();
  keys.add("open");
  keys.add("closed", { enabled: () => false });
  keys.keymap.add("x", "open");
  keys.keymap.add("x", "closed");
  keys.keymap.add("y", "closed");
  keys.keymap.add("z", "missing");
  const taken = ["x", "y", "z"].map((character) => keys.keymap.key(key(character), ROOT));
  assertEquals(keys.ran, ["open"]);
  assertEquals(taken, [true, false, false]);
});

test("a sequence waits for its next stroke", () => {
  const keys = bench();
  keys.add("save");
  keys.keymap.add("ctrl+x ctrl+s", "save");
  assertEquals(keys.keymap.key(key("x", { ctrl: true }), ROOT), true);
  assertEquals(keys.keymap.pending(), "ctrl+x");
  assertEquals(keys.ran, []);
  assertEquals(keys.keymap.key(key("s", { ctrl: true }), ROOT), true);
  assertEquals(keys.ran, ["save"]);
  assertEquals(keys.keymap.pending(), "");
});

test("a sequence prefix runs alone after the wait", () => {
  const keys = bench();
  keys.add("one");
  keys.add("top");
  keys.keymap.add("g", "one");
  keys.keymap.add("g g", "top");
  keys.keymap.key(key("g"), ROOT);
  keys.clock.advance(WAIT_MS - 1);
  assertEquals([keys.ran, keys.keymap.pending()], [[], "g"]);
  keys.clock.advance(1);
  assertEquals([keys.ran, keys.keymap.pending()], [["one"], ""]);
});

test("escape cancels a sequence and an unmatched stroke goes on as a new key", () => {
  const keys = bench();
  keys.add("save");
  keys.add("alpha");
  keys.add("prefix");
  keys.keymap.add("ctrl+x ctrl+s", "save");
  keys.keymap.add("ctrl+x", "prefix");
  keys.keymap.add("a", "alpha");
  keys.keymap.key(key("x", { ctrl: true }), ROOT);
  const escaped = keys.keymap.key(named("esc"), ROOT);
  keys.keymap.key(key("x", { ctrl: true }), ROOT);
  const unmatched = keys.keymap.key(key("a"), ROOT);
  keys.keymap.key(key("x", { ctrl: true }), ROOT);
  keys.keymap.cancel();
  const after = keys.keymap.key(key("b"), ROOT);
  // The prefix binding never runs: escape, an unmatched stroke, and a cancel each drop it.
  assertEquals([escaped, unmatched, after], [true, true, false]);
  assertEquals(keys.ran, ["alpha"]);
  assertEquals(keys.keymap.pending(), "");
  keys.clock.advance(WAIT_MS);
  assertEquals(keys.ran, ["alpha"]);
});

test("a binding outside the active atoms neither runs nor starts a sequence", () => {
  const keys = bench();
  keys.add("save");
  keys.add("quit");
  keys.keymap.add("ctrl+x ctrl+s", "save", { in: "editor" });
  keys.keymap.add("ctrl+x", "quit");
  assertEquals(keys.keymap.key(key("x", { ctrl: true }), ROOT), true);
  assertEquals(keys.ran, ["quit"]);
  assertEquals(keys.keymap.pending(), "");
});

test("a deeper single key runs before a shallower sequence and a disabled sequence takes no key", () => {
  const keys = bench();
  keys.add("top");
  keys.add("down");
  keys.add("closed", { enabled: () => false });
  keys.keymap.add("g g", "top");
  keys.keymap.add("g", "down", { in: "list" });
  keys.keymap.add("z z", "closed");
  keys.keymap.add("q q", "missing");
  assertEquals(keys.keymap.key(key("g"), [...ROOT, "list"]), true);
  assertEquals(keys.keymap.pending(), "");
  assertEquals(keys.ran, ["down"]);
  assertEquals(keys.keymap.key(key("g"), ROOT), true);
  assertEquals(keys.keymap.pending(), "g");
  keys.keymap.cancel();
  assertEquals([keys.keymap.key(key("z"), ROOT), keys.keymap.key(key("q"), ROOT)], [false, false]);
  assertEquals(keys.keymap.pending(), "");
});

test("a deeper single key that gives false starts the shallower sequence, and its wait runs the key no second time", () => {
  const keys = bench();
  const runs: string[] = [];
  keys.add("quit");
  keys.add("idle", {
    run: () => {
      runs.push("idle");
      return false;
    },
  });
  keys.keymap.add("ctrl+c ctrl+c", "quit");
  keys.keymap.add("ctrl+c", "idle", { in: "list" });
  const atoms = [...ROOT, "list"];
  keys.keymap.key(key("c", { ctrl: true }), atoms);
  const waiting = keys.keymap.pending();
  keys.clock.advance(WAIT_MS);
  const after = [keys.keymap.pending(), [...runs]];
  keys.keymap.key(key("c", { ctrl: true }), atoms);
  keys.keymap.key(key("c", { ctrl: true }), atoms);
  assertEquals([waiting, after, runs, keys.ran], ["ctrl+c", ["", ["idle"]], ["idle", "idle"], ["quit"]]);
});

test("ctrl+c cancels a sequence that it does not continue", () => {
  const keys = bench();
  keys.add("save");
  keys.add("quit");
  keys.keymap.add("ctrl+x ctrl+s", "save");
  keys.keymap.add("ctrl+c ctrl+c", "quit");
  keys.keymap.key(key("x", { ctrl: true }), ROOT);
  const taken = keys.keymap.key(key("c", { ctrl: true }), ROOT);
  assertEquals([taken, keys.keymap.pending(), keys.ran], [true, "", []]);
});

test("a disposer during a wait cancels the wait", () => {
  const keys = bench();
  keys.add("save");
  const dispose = keys.keymap.add("ctrl+x ctrl+s", "save");
  keys.keymap.key(key("x", { ctrl: true }), ROOT);
  assertEquals(keys.keymap.pending(), "ctrl+x");
  dispose();
  assertEquals(keys.keymap.pending(), "");
});

test("keys of a command and each disposer remove only their own binding", () => {
  const keymap = bench().keymap;
  const first = keymap.add("ctrl+o", "open");
  const second = keymap.add("ctrl+o", "open");
  keymap.add("alt+x  o", "open");
  keymap.add("ctrl+w", "quit");
  assertEquals(keymap.list("open"), ["alt+x o", "ctrl+o"]);
  first();
  first();
  assertEquals(keymap.list("open"), ["alt+x o", "ctrl+o"]);
  second();
  assertEquals(keymap.list("open"), ["alt+x o"]);
});

test("commands check their names and run with args", () => {
  const keys = bench();
  const dispose = keys.add("notes:open", { description: "Open a note" });
  keys.add("off", { enabled: () => false });
  const bad = [() => keys.add("notes:open"), () => keys.add("a b"), () => keys.add("")];
  for (const call of bad) assert(assertThrows(call) instanceof TypeError);
  // A later change of the object changes neither the name nor the description.
  const renamed = {
    name: "first",
    run: () => {
      keys.ran.push("first");
    },
  };
  keys.commands.add(renamed);
  renamed.name = "second";
  assertEquals(
    [
      keys.commands.run("notes:open", { id: 3 }),
      keys.commands.run("off"),
      keys.commands.run("missing"),
      keys.commands.run("first"),
      keys.commands.run("second"),
    ],
    [true, false, false, true, false],
  );
  assertEquals(keys.ran, [["notes:open", { id: 3 }], "first"]);
  assertEquals(keys.commands.list(), [
    { name: "notes:open", description: "Open a note", enabled: true },
    { name: "off", enabled: false },
    { name: "first", enabled: true },
  ]);
  dispose();
  dispose();
  assertEquals(keys.commands.run("notes:open"), false);
});

test("an async command lets keys go on and a failure names it", async () => {
  const keys = bench();
  let finish: (() => void) | undefined;
  keys.commands.add({
    name: "dialog",
    run: () =>
      new Promise<void>((resolve) => {
        finish = resolve;
      }),
  });
  keys.commands.add({
    name: "broken",
    run: async () => {
      throw new Error("no disk");
    },
  });
  keys.commands.add({
    name: "sync",
    run: () => {
      throw new Error("bad state");
    },
  });
  keys.add("next");
  keys.keymap.add("d", "dialog");
  keys.keymap.add("n", "next");
  keys.keymap.key(key("d"), ROOT);
  keys.keymap.key(key("n"), ROOT);
  assertEquals(keys.ran, ["next"]);
  assert(finish !== undefined);
  finish();
  await waitForSettled();
  keys.commands.run("broken");
  keys.commands.run("sync");
  await waitForSettled();
  assertEquals(
    keys.faults.map((fault) => fault.split("\n")[0]),
    ["The command sync failed: Error: bad state", "The command broken failed: Error: no disk"],
  );
});

/**
 * Styles on a dark 24-bit terminal, with the background and the depth that a test can change. `frames` counts the asks
 * for a frame, and `changes` counts the changes of the look of the active theme.
 */
function themed() {
  const state = { truecolor: true, background: "dark" as "dark" | "light", frames: 0, changes: 0 };
  const styles = new Styles(
    () => state.truecolor,
    () => state.background,
    DEFAULT_THEME,
    () => {
      state.frames += 1;
    },
    () => {
      state.changes += 1;
    },
  );
  return { state, styles };
}

test("the newest style layer wins per field and null deletes", () => {
  const { styles } = themed();
  styles.add({ title: { fg: 3, bold: true } });
  const newer = styles.add({ title: { fg: "#102030", bold: null, italic: true } });
  assertEquals(styles.resolve("title"), { fg: "#102030", italic: true });
  newer();
  newer();
  assertEquals(styles.resolve("title"), { fg: 3, bold: true });
  assertEquals(styles.resolve("none"), {});
});

test("a link fills the missing fields and a cycle stops", () => {
  const { styles } = themed();
  styles.add({ base: { fg: 1, bg: 2, underline: true } });
  styles.add({ title: { inherits: "base", fg: 5 } });
  assertEquals(styles.resolve("title"), { fg: 5, bg: 2, underline: true });
  assertEquals(styles.resolve({ inherits: "title", bg: "reset" }), { fg: 5, bg: "reset", underline: true });
  // Each order of the first resolves gives the same result in a cycle.
  for (const order of [
    ["a", "b"],
    ["b", "a"],
  ]) {
    const own = themed().styles;
    own.add({ a: { inherits: "b", bold: true } });
    own.add({ b: { inherits: "a", dim: true } });
    for (const name of order) own.resolve(name);
    assertEquals(own.resolve("a"), { bold: true, dim: true });
    assertEquals(own.resolve("b"), { bold: true, dim: true });
  }
});

test("a palette color follows the depth and the background", () => {
  const { state, styles } = themed();
  styles.add({ accent: { fg: "accent", bg: "reset" } });
  const dark = styles.resolve("accent").fg;
  state.background = "light";
  styles.refresh();
  const light = styles.resolve("accent").fg;
  state.truecolor = false;
  styles.refresh();
  const indexed = styles.resolve("accent").fg;
  const background256 = styles.resolve({ bg: "danger" }).bg;
  assertEquals(
    [typeof dark, dark !== light, typeof indexed, indexed !== light, typeof background256],
    ["string", true, "number", true, "number"],
  );
});

test("notices keep the last hundred and count a repeat", () => {
  const notices = new Notices();
  const seen: [string, number][] = [];
  const dispose = notices.addListener((notice) => seen.push([notice.text, notice.count]));
  notices.add({ level: "error", source: "notes", text: "broken" });
  notices.add({ level: "error", source: "notes", text: "broken" });
  notices.add({ level: "warn", source: "notes", text: "broken" });
  dispose();
  dispose();
  for (let index = 0; index < 120; index += 1) notices.add({ level: "info", source: "host:yuke", text: `n${index}` });
  const list = notices.list();
  assertEquals(seen, [
    ["broken", 1],
    ["broken", 2],
    ["broken", 1],
  ]);
  assertEquals(list.length, 100);
  assertEquals([list[0]?.text, list.at(-1)?.text], ["n20", "n119"]);
  assert(Object.isFrozen(list[0]), "a notice is frozen");
});

test("a notice with another field of the host is no repeat", () => {
  const notices = new Notices();
  notices.add({ level: "warn", source: "lint", text: "3 errors", sessionId: "a" });
  notices.add({ level: "warn", source: "lint", text: "3 errors", sessionId: "b" });
  notices.add({ level: "warn", source: "lint", text: "3 errors", sessionId: "b" });
  notices.add({ level: "warn", source: "lint", text: "3 errors" });
  assertEquals(
    notices.list().map((notice) => [notice.sessionId, notice.count]),
    [
      ["a", 1],
      ["b", 2],
      [undefined, 1],
    ],
  );
});

test("each registration and its disposer ask for a frame", () => {
  const { state, styles } = themed();
  const keymap = new Keymap(
    bench().commands,
    () => {
      state.frames += 1;
    },
    new ManualClock().after,
  );
  const unbind = keymap.add("x", "test:x");
  const unset = styles.add({ title: { bold: true } });
  assertEquals(state.frames, 2);
  unbind();
  unset();
  // A second call of a disposer changes nothing, so it asks for no frame.
  unbind();
  unset();
  assertEquals(state.frames, 4);
});

test("one add of many groups asks for one frame and gives one disposer", () => {
  const { state, styles } = themed();
  const undo = styles.add({ a: { fg: 1 }, b: { fg: 2 } });
  const both = [styles.resolve("a"), styles.resolve("b")];
  const framesOfAdd = state.frames;
  undo();
  assertEquals(
    [both, framesOfAdd, styles.resolve("a"), styles.resolve("b"), state.frames],
    [[{ fg: 1 }, { fg: 2 }], 1, {}, {}, 2],
  );
});

test("a theme changes nothing until it is active, and its groups win over each style layer per field", () => {
  const { styles } = themed();
  styles.add({ title: { fg: 1, bold: true } });
  styles.addTheme("nord", { dark: { groups: { title: { fg: 2, underline: true } } } });
  const before = styles.resolve("title");
  styles.setTheme("nord");
  const active = styles.resolve("title");
  styles.add({ title: { fg: 3, italic: true } });
  const later = styles.resolve("title");
  styles.setTheme("default");
  assertEquals(
    [before, active, later, styles.resolve("title")],
    [
      { fg: 1, bold: true },
      { fg: 2, bold: true, underline: true },
      { fg: 2, bold: true, italic: true, underline: true },
      { fg: 3, bold: true, italic: true },
    ],
  );
});

test("the remover of a theme choice brings back the theme before it, and an older remover leaves a newer choice", () => {
  const { styles } = themed();
  styles.addTheme("nord", {});
  styles.addTheme("dusk", {});
  const removeNord = styles.setTheme("nord");
  const removeDusk = styles.setTheme("dusk");
  const names = [styles.theme];
  removeNord();
  names.push(styles.theme);
  removeDusk();
  removeDusk();
  names.push(styles.theme);
  assertEquals(names, ["dusk", "dusk", "default"]);
});

test("a group that a theme does not name follows the palette of the theme, also through a link", () => {
  const { styles } = themed();
  styles.add({
    "b.title": { fg: "accent", bold: true },
    "b.link": { inherits: "b.title" },
    "b.fixed": { fg: "#ff0000" },
  });
  styles.addTheme("nord", { dark: { palette: { accent: "#88c0d0" } } });
  styles.setTheme("nord");
  assertEquals(
    [styles.resolve("b.title"), styles.resolve("b.link"), styles.resolve("b.fixed")],
    [{ fg: "#88c0d0", bold: true }, { fg: "#88c0d0", bold: true }, { fg: "#ff0000" }],
  );
});

test("a theme gives the look of the background, and one look serves both", () => {
  const { state, styles } = themed();
  styles.add({ title: { fg: "accent" } });
  styles.addTheme("two", { dark: { palette: { accent: 1 } }, light: { palette: { accent: 2 } } });
  styles.addTheme("one", { light: { palette: { accent: 3 } } });
  styles.setTheme("two");
  const dark = styles.resolve("title").fg;
  state.background = "light";
  styles.refresh();
  const light = styles.resolve("title").fg;
  styles.setTheme("one");
  const onlyLight = styles.resolve("title").fg;
  state.background = "dark";
  styles.refresh();
  assertEquals([dark, light, onlyLight, styles.resolve("title").fg], [1, 2, 3, 3]);
});

test("a theme inherits by name in any order, wins per field, and a cycle stops", () => {
  const { styles } = themed();
  styles.setTheme("mine");
  styles.addTheme("mine", {
    inherits: "nord",
    dark: { palette: { danger: 7 }, groups: { title: { fg: 2, bold: null } } },
  });
  styles.addTheme("nord", {
    dark: { palette: { accent: 5, danger: 6 }, groups: { title: { fg: 1, bold: true, underline: true } } },
  });
  styles.add({ a: { fg: "accent" }, d: { fg: "danger" } });
  assertEquals(
    [styles.resolve("title"), styles.resolve("a").fg, styles.resolve("d").fg],
    [{ fg: 2, underline: true }, 5, 7],
  );
  styles.addTheme("nord", { inherits: "mine", dark: { palette: { accent: 8 } } });
  assertEquals(styles.resolve("a").fg, 8);
});

test("the newest theme of a name wins, and its remover gives the older one back", () => {
  const { state, styles } = themed();
  styles.add({ a: { fg: "accent" } });
  styles.setTheme("nord");
  const first = state.changes;
  styles.addTheme("nord", { dark: { palette: { accent: 1 } } });
  const undo = styles.addTheme("nord", { dark: { palette: { accent: 2 } } });
  const newest = styles.resolve("a").fg;
  undo();
  undo();
  assertEquals(
    [newest, styles.resolve("a").fg, styles.themes(), state.changes - first],
    [2, 1, ["default", "nord"], 3],
  );
});

test("the change of the look of the active theme is told once, and another theme is not told", () => {
  const { state, styles } = themed();
  styles.addTheme("other", {});
  assertEquals(state.changes, 0);
  styles.setTheme("nord");
  styles.setTheme("nord");
  assertEquals(state.changes, 1);
  const undo = styles.addTheme("nord", {});
  assertEquals(state.changes, 2);
  const other = styles.addTheme("base", {});
  assertEquals(state.changes, 2);
  other();
  assertEquals(state.changes, 2);
  undo();
  assertEquals(state.changes, 3);
  styles.setTheme("default");
  assertEquals(state.changes, 4);
});

test("the default theme name is reserved", () => {
  const { styles } = themed();
  assert(assertThrows(() => styles.addTheme("default", {})) instanceof TypeError);
  assertEquals(styles.themes(), ["default"]);
});

test("the palette color fg reaches each cell without a color, and it wins over no color that a style adds", () => {
  const { state, styles } = themed();
  styles.add({
    plain: { bold: true },
    colored: { fg: 1 },
    band: { bg: 2 },
    reset: { fg: "reset" },
  });
  const onDefault = [styles.cell(undefined), styles.cell("plain"), styles.cell(["colored", "band"])];
  styles.addTheme("nord", { dark: { palette: { fg: "#eceff4" } } });
  styles.setTheme("nord");
  const fg = "#eceff4";
  const themedCells = [
    styles.cell(undefined),
    styles.cell("unknown"),
    styles.cell("plain"),
    styles.cell({ italic: true }),
    styles.cell(["plain", "band"]),
    styles.cell(["colored", "band"]),
    styles.cell("reset"),
    styles.cell([]),
  ];
  state.truecolor = false;
  styles.refresh();
  assertEquals(
    [onDefault, themedCells, styles.cell(undefined)],
    [
      [{}, { bold: true }, { fg: 1, bg: 2 }],
      [
        { fg },
        { fg },
        { fg, bold: true },
        { fg, italic: true },
        { fg, bold: true, bg: 2 },
        { fg: 1, bg: 2 },
        { fg: "reset" },
        { fg },
      ],
      { fg: 255 },
    ],
  );
});

test("the palette color bg reaches each cell without a background, and fg stays apart from it", () => {
  const { state, styles } = themed();
  styles.add({
    plain: { bold: true },
    band: { bg: 2 },
    colored: { fg: 1 },
    terminal: { bg: "reset" },
    reversed: { reverse: true },
  });
  styles.addTheme("dusk", { dark: { palette: { bg: "#2e3440" } } });
  styles.addTheme("both", { dark: { palette: { fg: 5, bg: 6 } } });
  styles.setTheme("dusk");
  const bg = "#2e3440";
  const dusk = [
    styles.cell(undefined),
    styles.cell("plain"),
    styles.cell("band"),
    styles.cell(["colored", "plain"]),
    styles.cell("terminal"),
    styles.cell("reversed"),
  ];
  styles.setTheme("both");
  const both = [styles.cell(undefined), styles.cell("colored"), styles.cell("band"), styles.cell(["colored", "band"])];
  styles.setTheme("dusk");
  state.truecolor = false;
  assertEquals(
    [dusk, both, styles.cell(undefined)],
    [
      [{ bg }, { bold: true, bg }, { bg: 2 }, { fg: 1, bold: true, bg }, { bg: "reset" }, { reverse: true, bg }],
      [
        { fg: 5, bg: 6 },
        { fg: 1, bg: 6 },
        { fg: 5, bg: 2 },
        { fg: 1, bg: 2 },
      ],
      { bg: 237 },
    ],
  );
});

test("a terminal without 24-bit color gets the nearest index for each hex color", () => {
  const { state, styles } = themed();
  state.truecolor = false;
  styles.add({
    red: { fg: "#ff0000" },
    white: { fg: "#ffffff" },
    gray: { bg: "#808080" },
    mid: { fg: "#87afd7" },
    index: { fg: 9 },
    reset: { fg: "reset" },
    themed: { fg: "accent" },
  });
  styles.addTheme("hex", { dark: { palette: { accent: "#000000" } } });
  styles.setTheme("hex");
  assertEquals(
    [
      styles.resolve("red").fg,
      styles.resolve("white").fg,
      styles.resolve("gray").bg,
      styles.resolve("mid").fg,
      styles.resolve("index").fg,
      styles.resolve("reset").fg,
      styles.resolve("themed").fg,
    ],
    [196, 231, 244, 110, 9, "reset", 16],
  );
});

test("the default theme sits below each style layer and each other theme, and a name that it holds keeps its other fields", () => {
  const { styles } = themed();
  const defaultColor = styles.resolve("chat.error").fg;
  assertEquals([styles.theme, typeof defaultColor, styles.resolve("chat.error").bold], ["default", "string", true]);
  const undo = styles.add({ "chat.error": { fg: 1 } });
  assertEquals(styles.resolve("chat.error"), { fg: 1, bold: true });
  styles.addTheme("nord", { dark: { groups: { "chat.error": { fg: 2 } } } });
  styles.setTheme("nord");
  assertEquals(styles.resolve("chat.error"), { fg: 2, bold: true });
  styles.setTheme("default");
  undo();
  assertEquals(styles.resolve("chat.error"), { fg: defaultColor, bold: true });
});

test("a theme with a 256-color palette uses it only without 24-bit color, and inherits the rest", () => {
  const { state, styles } = themed();
  styles.add({ a: { fg: "accent" }, d: { fg: "danger" }, w: { fg: "warn" } });
  styles.addTheme("base", { dark: { palette: { warn: 7 } } });
  styles.addTheme("nord", {
    inherits: "base",
    dark: { palette: { accent: "#ff0000", danger: "#00ff00" }, palette256: { accent: 99 } },
  });
  styles.setTheme("nord");
  const colors = () => [styles.resolve("a").fg, styles.resolve("d").fg, styles.resolve("w").fg];
  const truecolor = colors();
  state.truecolor = false;
  styles.refresh();
  assertEquals(
    [truecolor, colors()],
    [
      ["#ff0000", "#00ff00", 7],
      [99, 46, 7],
    ],
  );
});
