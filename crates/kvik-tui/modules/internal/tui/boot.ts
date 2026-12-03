/** The start of the terminal interface: the core on the terminal, the keys of the core commands, and the frame loop. */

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
import type { DefaultTheme } from "kvik:internal/tui/styles";
import type { ClipboardImage, JsonValue } from "kvik:tui";

/** What the host gives the core at its start. */
export interface BootOptions {
  /** The theme below each other theme: the look of the host. */
  readonly defaultTheme: DefaultTheme;
  /** Read an image from the clipboard of the system. */
  readonly readImage: () => Promise<ClipboardImage | undefined>;
  /** Take a value that the host sends to its own code, such as a notice. */
  readonly onHostValue: (value: JsonValue) => void;
}

/**
 * Start the core on the terminal and its frame loop. A second call in a runtime throws, because `term.run` runs once.
 *
 * @param options What the host gives the core.
 * @returns The core.
 */
export function startCore(options: BootOptions): Core {
  const core = new Core({
    width: () => term.width,
    height: () => term.height,
    background: () => term.background,
    truecolor: () => term.truecolor,
    defaultTheme: options.defaultTheme,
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
    readImage: options.readImage,
    quit: (text) => term.quit(text),
    suspend: () => term.suspend(),
  });

  core.keymap.add("ctrl+c ctrl+c", `${CORE}:quit`);
  core.keymap.add("ctrl+z", `${CORE}:suspend`);

  term.run({
    event(event: TermEvent): void {
      if (event.type === "host") options.onHostValue(event.value);
      else core.event(event);
    },
    draw(): void {
      core.draw();
    },
  });
  return core;
}
