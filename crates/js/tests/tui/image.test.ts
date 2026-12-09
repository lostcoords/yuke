// The images of the terminal interface on a test grid, which shows the placeholder cells of kitty images: the decode,
// the cells of a drawn image, its rows for a width, and a close.

import type { ImageBitmap, LiveImage, View } from "kvik:tui";
import { assert, assertEquals, assertRejects, createFrame, test } from "yuke:test";
import { grayPng } from "./png.ts";

/** A gray PNG of 4 × 2 pixels. */
const PNG = grayPng(4, 2, new Uint8Array(8).fill(7));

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

test("a live image takes the size of each frame, and after a close it has no size and draws nothing", async () => {
  let image: LiveImage | undefined;
  const view: View = {
    draw: (canvas) => {
      if (image !== undefined) canvas.drawImage(image, 1, 0, 4, 1);
    },
  };
  using frame = createFrame({ width: 6, height: 2 }, () => view);
  const tui = frame.surface("demo").tui;
  image = tui.createLiveImage();
  assertEquals([image.width, image.height, tui.imageRows(image, 4)], [0, 0, 0]);

  await image.update(PNG);
  assertEquals([image.width, image.height, tui.imageRows(image, 4)], [4, 2, 1]);
  assertEquals(
    frame.draw().cells[0]?.map((cell) => cell.text),
    [" ", "\u{10eeee}\u{0305}\u{0305}", "\u{10eeee}", "\u{10eeee}", "\u{10eeee}", " "],
  );
  await image.update(grayPng(2, 4, new Uint8Array(8)));
  assertEquals([image.width, image.height, tui.imageRows(image, 4)], [2, 4, 4]);

  image.close();
  await image.update(PNG);
  assertEquals([image.width, image.height], [0, 0]);
  assertEquals(
    frame.draw().cells[0]?.map((cell) => cell.text),
    [" ", " ", " ", " ", " ", " "],
  );
});

test("a live update of bytes that are no image rejects, and the frame before stays", async () => {
  using frame = createFrame({ width: 6, height: 2 });
  const image = frame.surface("demo").tui.createLiveImage();
  await image.update(PNG);
  await assertRejects(() => image.update(Uint8Array.from([1, 2, 3])));
  assertEquals([image.width, image.height], [4, 2]);
});
