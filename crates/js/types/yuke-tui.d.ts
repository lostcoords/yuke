// The declaration of the public module `yuke:tui`, and the fields that yuke adds to the types of `kvik:tui`.

declare module "kvik:tui" {
  import type { Media, SessionId } from "yuke:protocol";

  interface Notice {
    /** The session of the notice, when it has one. */
    readonly sessionId?: SessionId | undefined;
  }

  /** An image in the store of the session. */
  interface EditorMedia extends Media {}
}

/**
 * The terminal interface of a plugin. `ctx.get("tui")` gives a `Tui` in the terminal interface and `undefined` in the
 * other modes. The types of the views, the widgets, and the helpers are in `kvik:tui`.
 */
declare module "yuke:tui" {
  import type { Tui as KvikTui } from "kvik:tui";
  import type { SessionId } from "yuke:protocol";

  /** How the terminal interface started. A reload keeps the folder and the session. */
  export interface Startup {
    /** The folder that yuke started in. */
    readonly folder: string;
    /** The session of `--continue` or `--resume`. The chat shows it at the start, and a reload keeps its own session. */
    readonly sessionId?: SessionId | undefined;
    /** The version of yuke, such as `0.1.0`. */
    readonly version: string;
  }

  /**
   * The surface of one plugin: the `Tui` of `kvik:tui`, whose owner is the plugin, and how yuke started.
   * - The owner prefix is the plugin name: the command `open` of the plugin `notes` is `notes:open`.
   * - The bundled plugins load first, then the plugins in config order. A later root view wraps an earlier one.
   * - The stop of the plugin removes each registration and mount of its surface, and a later call throws.
   */
  export interface Tui extends KvikTui {
    /** How the terminal interface started. */
    readonly startup: Startup;
  }
}
