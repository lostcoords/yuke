/**
 * The link between the plugin loader and the core of the terminal interface. The boot sets it in TUI mode; in the
 * RPC and the print mode it stays unset, and no terminal part loads.
 */
import type { Tui } from "yuke:tui";

let bind: ((owner: string, signal: AbortSignal) => Tui) | undefined;

/**
 * Set the function that makes the surface of each plugin. The boot calls it once. A test host sets the surfaces of its
 * frame, and `undefined` at its close.
 */
export function setSurfaces(surface: ((owner: string, signal: AbortSignal) => Tui) | undefined): void {
  bind = surface;
}

/** The surface of the plugin `owner`, which stops with `signal`. The host loads a terminal part only after `setSurfaces`. */
export function surfaceOf(owner: string, signal: AbortSignal): Tui {
  if (bind === undefined) throw new Error("the terminal interface has not started");
  return bind(owner, signal);
}
