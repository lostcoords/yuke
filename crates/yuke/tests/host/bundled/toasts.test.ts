// The bundled toasts show the notices of the core as a stack at the top right.

import type { NoticeParams } from "yuke:protocol";
import { assert, assertEquals, createFrame, createHost, type FrameTest, test } from "yuke:test";

/** Give the toast part of each row of `frame`. The part starts at `column`, and the test trims it. */
function stack(frame: FrameTest, column = 25): string[] {
  return frame
    .rows()
    .map((row) => row.slice(column).trim())
    .filter((row) => row !== "");
}

const NONE = { shift: false, alt: false, ctrl: false, super: false, hyper: false, meta: false };

const notice = (level: NoticeParams["level"], source: string, text: string, sessionId?: string): NoticeParams => ({
  level,
  source,
  text,
  ...(sessionId === undefined ? {} : { sessionId }),
});

test("an info toast shows at the top right with its level bar and leaves after 4 s", async () => {
  using frame = createFrame({ width: 50, height: 8 });
  await using _host = await createHost({ frame, plugins: [{ bundled: "toasts" }] });
  frame.notice(notice("info", "lint", "all clean"));
  const shown = stack(frame);
  frame.advance(3999);
  const before = stack(frame);
  frame.advance(1);
  assertEquals([shown, before, stack(frame)], [["▌ lint", "▌ all clean"], ["▌ lint", "▌ all clean"], []]);
});

test("a warning and an error stay, and debug shows no toast", async () => {
  using frame = createFrame({ width: 50, height: 10 });
  await using _host = await createHost({ frame, plugins: [{ bundled: "toasts" }] });
  frame.notice(notice("debug", "console", "trace"));
  frame.notice(notice("warn", "lint", "3 errors"));
  frame.notice(notice("error", "host:session", "the turn failed"));
  frame.advance(60_000);
  assertEquals(stack(frame), ["▌ lint", "▌ 3 errors", "▌ session", "▌ the turn failed"]);
});

test("an equal notice raises the count of its toast and starts its wait again, also with others between", async () => {
  using frame = createFrame({ width: 50, height: 12 });
  await using _host = await createHost({ frame, plugins: [{ bundled: "toasts" }] });
  frame.notice(notice("info", "lint", "all clean"));
  frame.advance(3000);
  frame.notice(notice("warn", "other", "between"));
  frame.notice(notice("info", "lint", "all clean"));
  frame.advance(3000);
  const merged = stack(frame);
  frame.notice(notice("warn", "lint", "3 errors", "a"));
  frame.notice(notice("warn", "lint", "3 errors", "b"));
  assertEquals(
    [merged, stack(frame).filter((row) => row.startsWith("▌ lint"))],
    [
      ["▌ lint ×2", "▌ all clean", "▌ other", "▌ between"],
      ["▌ lint ×2", "▌ lint", "▌ lint"],
    ],
  );
});

test("a full stack drops its oldest info toast, else its oldest toast", async () => {
  using frame = createFrame({ width: 50, height: 20 });
  await using _host = await createHost({ frame, plugins: [{ bundled: "toasts" }] });
  frame.notice(notice("warn", "w1", "a"));
  frame.notice(notice("info", "i1", "b"));
  frame.notice(notice("warn", "w2", "c"));
  frame.notice(notice("warn", "w3", "d"));
  frame.notice(notice("error", "e1", "e"));
  const titles = (): string[] => stack(frame).filter((_, at) => at % 2 === 0);
  const first = titles();
  frame.notice(notice("error", "e2", "f"));
  assertEquals(
    [first, titles()],
    [
      ["▌ w1", "▌ w2", "▌ w3", "▌ e1"],
      ["▌ w2", "▌ w3", "▌ e1", "▌ e2"],
    ],
  );
});

test("a click dismisses its toast and ctrl+l dismisses all", async () => {
  using frame = createFrame({ width: 50, height: 10 });
  await using _host = await createHost({ frame, plugins: [{ bundled: "toasts" }] });
  frame.notice(notice("warn", "first", "a"));
  frame.notice(notice("warn", "second", "b"));
  const press = (button: "left" | "right"): void =>
    frame.mouse({ type: "mouse", column: 30, row: 4, action: "press", button, modifiers: NONE });
  press("right");
  const right = stack(frame).length;
  press("left");
  const clicked = stack(frame);
  frame.key("ctrl+l");
  assertEquals([right, clicked, stack(frame)], [4, ["▌ first", "▌ a"], []]);
});

test("the history shows a source from yuke without host:", async () => {
  using frame = createFrame({ width: 50, height: 10 });
  await using _host = await createHost({ frame, plugins: [{ bundled: "toasts" }] });
  frame.notice(notice("error", "host:session", "the turn failed"));
  frame.surface("demo").tui.commands.run("toasts:history");
  frame.draw();

  assertEquals(
    frame.rows().filter((row) => row.startsWith("error ")),
    ["error session: the turn failed"],
  );
});

test("the notices from before the load show, and the history lists each notice, the newest first", async () => {
  using frame = createFrame({ width: 50, height: 10 });
  frame.notice(notice("info", "early", "hello"));
  frame.notice(notice("error", "plugin", "did not load"));
  frame.notice(notice("error", "plugin", "did not load"));
  await using _host = await createHost({ frame, plugins: [{ bundled: "toasts" }] });
  frame.draw();
  const shown = stack(frame);
  frame.notice(notice("info", "late", "bye"));
  frame.surface("demo").tui.commands.run("toasts:history");
  frame.draw();
  const listed = frame.rows().filter((row) => /^(info|error) /.test(row));
  assertEquals(
    [shown, listed],
    [
      ["▌ early", "▌ hello", "▌ plugin ×2", "▌ did not load"],
      ["info late: bye", "error plugin ×2: did not load", "info early: hello"],
    ],
  );
});

test("the history shows the first line of a notice, and Enter and Esc close it", async () => {
  using frame = createFrame({ width: 50, height: 10 });
  frame.notice(notice("warn", "lint", "first line\nsecond line", "s9"));
  await using _host = await createHost({ frame, plugins: [{ bundled: "toasts" }] });
  const listed = (): string[] => frame.rows().filter((row) => row.startsWith("warn "));
  const open = (): void => {
    frame.surface("demo").tui.commands.run("toasts:history");
    frame.draw();
  };
  open();
  const shown = listed();
  frame.key("esc");
  const afterEsc = listed();
  open();
  frame.key("enter");
  assertEquals([shown, afterEsc, listed()], [["warn lint: first line  s9"], [], []]);
});

test("a toast has a default look per level that a plugin changes", async () => {
  using frame = createFrame({ width: 50, height: 12 });
  await using _host = await createHost({ frame, plugins: [{ bundled: "toasts" }] });
  frame.notice(notice("error", "lint", "failed"));
  frame.notice(notice("warn", "lint", "careful"));
  const looks = () => {
    const cells = frame.draw().cells;
    return [cells[1]?.[25], cells[1]?.[27], cells[2]?.[27], cells[1]?.[45], cells[4]?.[27], cells[4]?.[25]].map(
      (cell) => cell?.style,
    );
  };
  const before = looks();
  frame.surface("theme").tui.styles.add({
    "toast.body": { fg: 1, bg: 2 },
    "toast.error": { fg: 3 },
    "toast.warn": { fg: 4 },
    "toast.title": { bold: null, italic: true },
  });
  // The level sets the color of the bar, and the body has a background.
  assert(before[0]?.fg !== undefined && before[5]?.fg !== undefined && before[2]?.bg !== undefined);
  assertEquals(
    [before[0]?.fg !== before[5]?.fg, looks()],
    [
      true,
      [
        { fg: 3, bg: 2 },
        { fg: 3, bg: 2, italic: true },
        { fg: 1, bg: 2 },
        { fg: 1, bg: 2 },
        { fg: 4, bg: 2, italic: true },
        { fg: 4, bg: 2 },
      ],
    ],
  );
});
