/**
 * The link between the plugin loader and the core of the terminal interface. The boot sets it in TUI mode; in the
 * RPC and the print mode it stays unset, so `ctx.get("tui")` gives `undefined`.
 */
import type { Core } from "kvik:internal/tui/core";
import { createSurface } from "kvik:internal/tui/surface";
import type { Startup, Tui } from "yuke:tui";

let bind: ((owner: string, signal: AbortSignal) => Tui) | undefined;

/**
 * Set the function that makes the surface of each plugin. The boot calls it once. A test host sets the surfaces of its
 * frame, and `undefined` at its close.
 */
export function setSurfaces(surface: ((owner: string, signal: AbortSignal) => Tui) | undefined): void {
  bind = surface;
}

/** The surface of the plugin `owner`, which stops with `signal`, or `undefined` outside the terminal interface. */
export function surfaceOf(owner: string, signal: AbortSignal): Tui | undefined {
  return bind?.(owner, signal);
}

/**
 * The surface of the plugin `owner` on `core`: the surface of kvik with `startup`. The surface is the prototype, so its
 * getters, such as `size`, read the state of each call.
 *
 * @param core The core of the terminal interface.
 * @param owner The plugin name.
 * @param signal Stops the plugin.
 * @param startup How the terminal interface started.
 * @returns The `Tui` of `ctx.get("tui")`.
 */
export function pluginSurface(core: Core, owner: string, signal: AbortSignal, startup: Startup): Tui {
  const frozen = Object.freeze({ ...startup });
  return Object.freeze(
    Object.create(createSurface(core, owner, signal), { startup: { value: frozen, enumerable: true } }),
  );
}
