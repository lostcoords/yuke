/** The boot of the terminal interface: the core on the terminal and the keys of the core commands. */

import { type TermEvent, term } from "kvik:internal/term";
import { CORE, Core } from "kvik:internal/tui/core";
import {
  termCellPixels,
  termCreateImage,
  termCreateLiveImage,
  termDeleteImage,
  termImage,
  termImages,
  termUpdateLiveImage,
} from "kvik:internal/tui/native";
import { announce } from "yuke:internal/facts";
import { clipboardReadImage, tuiStartup } from "yuke:internal/native";
import { DEFAULT_THEME } from "yuke:internal/tui/default-theme";
import { setSurfaces } from "yuke:internal/tui/host";
import { createSurface } from "yuke:internal/tui/surface";
import type { NoticeParams } from "yuke:protocol";

const core = new Core({
  width: () => term.width,
  height: () => term.height,
  background: () => term.background,
  truecolor: () => term.truecolor,
  defaultTheme: DEFAULT_THEME,
  text: (column, row, text, style, left, right) => term.text(column, row, text, style, left, right),
  fill: (column, row, width, height, style) => term.fill(column, row, width, height, style),
  images: termImages,
  cellPixels: termCellPixels,
  createImage: termCreateImage,
  deleteImage: termDeleteImage,
  createLiveImage: termCreateLiveImage,
  updateLiveImage: termUpdateLiveImage,
  image: termImage,
  cursor: (cursor) => term.cursor(cursor),
  title: (title) => term.title(title),
  requestFrame: (delay) => term.requestFrame(delay),
  after: (delay, callback) => {
    const timer = setTimeout(callback, delay);
    return () => clearTimeout(timer);
  },
  // A monotonic clock, so a change of the system time does not move a duration.
  now: () => performance.now(),
  copy: (text) => term.copy(text),
  readImage: async () => {
    const bytes = await clipboardReadImage();
    return bytes === undefined ? undefined : Object.freeze({ bytes, mimeType: "image/png" });
  },
  quit: (text) => term.quit(text),
  suspend: () => term.suspend(),
  startup: tuiStartup,
});

core.addThemeListener((change) => announce("theme.changed", change));
core.keymap.add("ctrl+c ctrl+c", `${CORE}:quit`);
core.keymap.add("ctrl+z", `${CORE}:suspend`);
core.commands.add({
  name: `${CORE}:reload`,
  description: "Reload the plugins",
  slash: "reload",
  run: () => term.askHost({ kind: "reload", snapshot: core.snapshot() }),
});
setSurfaces((owner, signal) => createSurface(core, owner, signal));

term.run({
  event(event: TermEvent): void {
    if (event.type === "host") {
      // yuke sends `HostValue` of `crates/yuke/src/tui.rs`.
      const value = event.value as { readonly kind: "notice"; readonly notice: NoticeParams };
      if (value.kind === "notice") core.notices.add(value.notice);
      return;
    }
    core.event(event);
  },
  draw(): void {
    core.draw();
  },
});
