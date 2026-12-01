/**
 * The images of `yuke:tui`: `ImageBitmap`, an image that is decoded once, as the `ImageBitmap` of the web, and
 * `LiveImage`, an image whose frames a plugin replaces.
 */
import type { Driver } from "yuke:internal/tui/core";
import type { ImageBitmap as Bitmap, LiveImage as Live } from "yuke:tui";

/** The size of an image in pixels. */
export interface ImageSize {
  readonly width: number;
  readonly height: number;
}

/** What `createImage` of the driver gives. */
export interface CreatedImage extends ImageSize {
  readonly id: number;
}

export class ImageBitmap implements Bitmap {
  readonly #delete: (id: number) => void;
  #id: number | undefined;
  width: number;
  height: number;

  constructor(created: CreatedImage, remove: (id: number) => void) {
    this.#delete = remove;
    this.#id = created.id;
    this.width = created.width;
    this.height = created.height;
  }

  /** The id of the image in the terminal, or `undefined` after a close. */
  get id(): number | undefined {
    return this.#id;
  }

  close(): void {
    if (this.#id === undefined) return;
    this.#delete(this.#id);
    // As on the web, a closed image has no size.
    this.#id = undefined;
    this.width = 0;
    this.height = 0;
  }
}

export class LiveImage implements Live {
  readonly #driver: Pick<Driver, "updateLiveImage" | "deleteImage" | "requestFrame">;
  #id: number | undefined;
  width = 0;
  height = 0;

  constructor(id: number, driver: Pick<Driver, "updateLiveImage" | "deleteImage" | "requestFrame">) {
    this.#id = id;
    this.#driver = driver;
  }

  /** The id of the image in the terminal, or `undefined` after a close. */
  get id(): number | undefined {
    return this.#id;
  }

  async update(bytes: Uint8Array): Promise<void> {
    if (this.#id === undefined) return;
    const shown = await this.#driver.updateLiveImage(this.#id, bytes);
    if (shown === undefined) return;
    if (shown.width !== this.width || shown.height !== this.height) {
      this.width = shown.width;
      this.height = shown.height;
      // A new aspect can change the rows of the image.
      this.#driver.requestFrame();
    }
  }

  close(): void {
    if (this.#id === undefined) return;
    this.#driver.deleteImage(this.#id);
    this.#id = undefined;
    this.width = 0;
    this.height = 0;
  }
}

/**
 * The rows that `image` takes at `width` cells with its aspect, for cells of `cell` pixels. Without a cell size, a
 * cell is twice as high as wide, as on most terminals.
 */
export function imageRows(image: ImageSize, width: number, cell: readonly [number, number] | undefined): number {
  if (image.width === 0 || width <= 0) return 0;
  const [cellWidth, cellHeight] = cell ?? [1, 2];
  return Math.max(1, Math.ceil((width * cellWidth * image.height) / (image.width * cellHeight)));
}
