/** The images of the media of one chat document: each blob loads once from its session, and `close` frees them all. */

import type { ImageBitmap } from "kvik:tui";
import type { ChatImageSource } from "yuke:chat";
import type { SessionHandle } from "yuke:plugins";
import type { Media } from "yuke:protocol";
import type { Tui } from "yuke:tui";

export class ChatImages implements ChatImageSource {
  readonly #tui: Tui;
  readonly #handle: () => SessionHandle | undefined;
  readonly #changed: () => void;
  /** The image of each blob digest. `undefined` while it loads, and also after a failed load, which keeps the label. */
  readonly #images = new Map<string, ImageBitmap | undefined>();
  #revision = 0;
  #closed = false;

  /** The images from the session of `handle`, drawn with `tui`. `changed` runs when an image comes. */
  constructor(tui: Tui, handle: () => SessionHandle | undefined, changed: () => void) {
    this.#tui = tui;
    this.#handle = handle;
    this.#changed = changed;
  }

  /** Grows when an image comes, and once when the handle of the session comes, so a media item asks again. */
  get revision(): number {
    return this.#revision + (this.#handle() === undefined ? 0 : 1);
  }

  image(media: Media): ImageBitmap | undefined {
    if (!this.#tui.images || !media.mimeType.startsWith("image/")) return undefined;
    const digest = media.blob.digest;
    if (this.#images.has(digest)) return this.#images.get(digest);
    const handle = this.#handle();
    if (handle === undefined) return undefined;
    this.#images.set(digest, undefined);
    void handle
      .getBlob(media.blob)
      .then((bytes) => this.#tui.createImageBitmap(bytes))
      .then(
        (image) => {
          if (this.#closed) {
            image.close();
            return;
          }
          this.#images.set(digest, image);
          this.#revision += 1;
          this.#changed();
        },
        // An image that does not load keeps its label.
        () => {},
      );
    return undefined;
  }

  rows(image: ImageBitmap, width: number): number {
    return this.#tui.imageRows(image, width);
  }

  /** Free each image. An image that comes later frees itself. */
  close(): void {
    this.#closed = true;
    for (const image of this.#images.values()) image?.close();
    this.#images.clear();
  }
}
