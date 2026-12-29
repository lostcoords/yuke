/** The boot of the terminal interface: the core on the terminal and the keys of the core commands. */
import {
  clipboardReadImage,
  termBackground,
  termCellPixels,
  termCopy,
  termCreateImage,
  termCreateLiveImage,
  termCursor,
  termDeleteImage,
  termFill,
  termImage,
  termImages,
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
  termUpdateLiveImage,
} from "yuke:internal/native";
import { CORE, Core, type TermEvent } from "yuke:internal/tui/core";
import { setSurfaces } from "yuke:internal/tui/host";
import { createSurface } from "yuke:internal/tui/surface";
import type { Startup } from "yuke:tui";

const core = new Core({
  width: () => termSize()[0],
  height: () => termSize()[1],
  background: termBackground,
  truecolor: termTruecolor,
  text: (column, row, text, style, left, right) => termText(column, row, text.toWellFormed(), style, left, right),
  fill: termFill,
  images: termImages,
  cellPixels: termCellPixels,
  createImage: termCreateImage,
  deleteImage: termDeleteImage,
  createLiveImage: termCreateLiveImage,
  updateLiveImage: termUpdateLiveImage,
  image: termImage,
  cursor: termCursor,
  title: (title) => termTitle(title?.toWellFormed()),
  requestFrame: (delay = 0) => termRequestFrame(delay),
  after: (delay, callback) => {
    const timer = setTimeout(callback, delay);
    return () => clearTimeout(timer);
  },
  // A monotonic clock, so a change of the system time does not move a duration.
  now: () => performance.now(),
  copy: (text) => termCopy(text.toWellFormed()),
  readImage: async () => {
    const bytes = await clipboardReadImage();
    return bytes === undefined ? undefined : Object.freeze({ bytes, mimeType: "image/png" });
  },
  quit: (text) => termQuit(text),
  suspend: termSuspend,
  reload: () => termReload(false),
  reloadServer: () => termReload(true),
  startup: () => JSON.parse(termStartup()) as Startup,
});

core.keymap.add("ctrl+c ctrl+c", `${CORE}:quit`);
core.keymap.add("ctrl+z", `${CORE}:suspend`);
setSurfaces((owner, signal) => createSurface(core, owner, signal));

termRun({
  event: (event) => core.event(event as TermEvent),
  draw: () => core.draw(),
  waitForIdle: () => core.waitForIdle(),
  snapshot: () => core.snapshot(),
  unsavedText: () => core.unsavedText(),
});
