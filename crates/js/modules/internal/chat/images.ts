/** The images of the media of one chat document: each blob loads once from its session, and `close` frees them all. */
import type { ChatImageSource } from "yuke:chat";
import type { SessionHandle } from "yuke:plugins";
import type { Media } from "yuke:protocol";
import type { ImageBitmap, Tui } from "yuke:tui";

export class ChatImages implements ChatImageSource {
  readonly #tui: Tui;
  readonly #handle: () => SessionHandle | undefined;
  readonly #changed: () => void;
  /** The image of each blob digest. `undefined` while it loads, and also after a failed load, which keeps the label. */
  readonly #images = new Map<string, ImageBitmap | undefined>();
  #revision = 0;
  /** A media block came before the handle of its session, so it waits for the handle. */
  #waiting = false;
  #closed = false;

  /** The images from the session of `handle`, drawn with `tui`. `changed` runs when an image comes. */
  constructor(tui: Tui, handle: () => SessionHandle | undefined, changed: () => void) {
    this.#tui = tui;
    this.#handle = handle;
    this.#changed = changed;
  }

  get revision(): number {
    // A new revision once the handle is there makes the items that wait ask for their images again.
    if (this.#waiting && this.#handle() !== undefined) {
      this.#waiting = false;
      this.#revision += 1;
    }
    return this.#revision;
  }

  image(media: Media): ImageBitmap | undefined {
    if (!this.#tui.images || !media.mimeType.startsWith("image/")) return undefined;
    const digest = media.blob.digest;
    if (this.#images.has(digest)) return this.#images.get(digest);
    const handle = this.#handle();
    if (handle === undefined) {
      this.#waiting = true;
      return undefined;
    }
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
