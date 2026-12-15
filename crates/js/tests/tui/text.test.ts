// The text functions of the terminal interface: cells, graphemes, fit, truncate, and wrap, in UTF-16 units. They need no display.

import { fit, graphemes, measure, truncate, wrap } from "kvik:tui";
import { assertEquals, test } from "yuke:test";

test("text functions count utf16 units and cells", () => {
  const text = "a\u4e2de\u0301\ud834\udd1e";
  assertEquals([measure(""), measure("a\tb"), measure("\u4e2d"), measure("\ud834")], [0, 6, 2, 1]);
  assertEquals(graphemes(text), new Int32Array([0, 1, 1, 1, 1, 2, 2, 2, 1, 4, 2, 1]));
  assertEquals(fit(text, 3), 2);
  assertEquals(wrap("hello world", 5), [
    { start: 0, end: 6, soft: true },
    { start: 6, end: 11, soft: false },
  ]);
});

test("truncate keeps a text that fits and cuts a longer one to the width with an ellipsis", () => {
  assertEquals(
    [
      truncate("hello", 5),
      truncate("hello world", 6),
      truncate("\u4e2d\u4e2d\u4e2d", 4),
      truncate("hello", 1),
      truncate("hello", 0),
      truncate("hello", -3),
    ],
    ["hello", "hello…", "\u4e2d…", "…", "", ""],
  );
});
