/** `ImageBitmap` of `yuke:tui`: an image that is decoded once, as the `ImageBitmap` of the web. */
import type { ImageBitmap as Bitmap } from "yuke:tui";

/** What `createImage` of the driver gives. */
export interface CreatedImage {
  readonly id: number;
  readonly width: number;
  readonly height: number;
}

export class ImageBitmap implements Bitmap {
  readonly #created: CreatedImage;
  readonly #delete: (id: number) => void;
  #closed = false;

  constructor(created: CreatedImage, remove: (id: number) => void) {
    this.#created = created;
    this.#delete = remove;
  }

  /** The id of the image in the terminal, or `undefined` after a close. */
  get id(): number | undefined {
    return this.#closed ? undefined : this.#created.id;
  }

  get width(): number {
    return this.#closed ? 0 : this.#created.width;
  }

  get height(): number {
    return this.#closed ? 0 : this.#created.height;
  }

  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    this.#delete(this.#created.id);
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
