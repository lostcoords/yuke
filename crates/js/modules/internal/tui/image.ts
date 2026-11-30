/** `ImageBitmap` of `yuke:tui`: an image that is decoded once, as the `ImageBitmap` of the web. */
import type { ImageBitmap as Bitmap } from "yuke:tui";

/** What `createImage` of the driver gives. */
export interface CreatedImage {
  readonly id: number;
  readonly width: number;
  readonly height: number;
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

/**
 * The rows that `image` takes at `width` cells with its aspect, for cells of `cell` pixels. Without a cell size, a
 * cell is twice as high as wide, as on most terminals.
 */
export function imageRows(image: Bitmap, width: number, cell: readonly [number, number] | undefined): number {
  if (image.width === 0 || width <= 0) return 0;
  const [cellWidth, cellHeight] = cell ?? [1, 2];
  return Math.max(1, Math.ceil((width * cellWidth * image.height) / (image.width * cellHeight)));
}
