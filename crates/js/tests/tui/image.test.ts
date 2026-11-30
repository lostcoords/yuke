// The images of the terminal interface on a test grid, which shows the placeholder cells of kitty images: the decode,
// the cells of a drawn image, its rows for a width, and a close.

import { assert, assertEquals, assertRejects, createFrame, test } from "yuke:test";
import type { ImageBitmap, View } from "yuke:tui";

/** A PNG of 4 × 2 pixels: a red row over a blue row. */
const PNG = Uint8Array.from([
  137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 4, 0, 0, 0, 2, 8, 2, 0, 0, 0, 240, 202, 234,
  52, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 71, 12, 72, 236, 255, 0, 103, 178, 7, 249, 38, 56,
  227, 143, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
]);

test("a drawn image gives placeholder cells in one color, and a closed image draws nothing", async () => {
  let image: ImageBitmap | undefined;
  const view: View = {
    draw: (canvas) => {
      if (image !== undefined) canvas.drawImage(image, 1, 0, 4, 1);
    },
  };
  using frame = createFrame({ width: 6, height: 2 }, () => view);
  const tui = frame.surface("demo").tui;
  image = await tui.createImageBitmap(PNG);
  // Without a cell size a cell is twice as high as wide, so 4 columns of a 4 × 2 image take 1 row.
  assertEquals([image.width, image.height, tui.imageRows(image, 4)], [4, 2, 1]);

  const cells = frame.draw().cells[0] ?? [];
  assertEquals(
    cells.map((cell) => cell.text),
    [" ", "\u{10eeee}\u{0305}\u{0305}", "\u{10eeee}", "\u{10eeee}", "\u{10eeee}", " "],
  );
  // The color of the cells holds the id of the image.
  const color = cells[1]?.style.fg;
  assert(typeof color === "string" && cells.slice(2, 5).every((cell) => cell.style.fg === color), String(color));

  image.close();
  assertEquals([image.width, image.height, tui.imageRows(image, 4)], [0, 0, 0]);
  assertEquals(
    frame.draw().cells[0]?.map((cell) => cell.text),
    [" ", " ", " ", " ", " ", " "],
  );
});

test("bytes that are no image reject", async () => {
  using frame = createFrame({ width: 6, height: 2 });
  await assertRejects(() => frame.surface("demo").tui.createImageBitmap(Uint8Array.from([1, 2, 3])));
});
