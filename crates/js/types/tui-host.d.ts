// The fields that yuke adds to the types of `kvik:tui`.

declare module "kvik:tui" {
  import type { Media, SessionId } from "yuke:protocol";

  interface Notice {
    /** The session of the notice, when it has one. */
    readonly sessionId?: SessionId | undefined;
  }

  /** A reload keeps the folder and the session. */
  interface Startup {
    /** The folder that yuke started in. */
    readonly folder: string;
    /** The session of `--continue` or `--resume`. The chat shows it at the start, and a reload keeps its own session. */
    readonly sessionId?: SessionId | undefined;
    /** The version of yuke, such as `0.1.0`. */
    readonly version: string;
  }

  /** An image in the store of the session. */
  interface EditorMedia extends Media {}
}
