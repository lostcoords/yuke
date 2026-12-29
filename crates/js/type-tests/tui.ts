// Type checks of `yuke:tui`. `tsc -p crates/js/tsconfig.json` runs them; nothing executes this file.

import type { TermEvent } from "yuke:internal/tui/core";
import type { TuiContext } from "yuke:plugins";
import type { KeyEvent, Style, StylePatch, Tui } from "yuke:tui";
import { check, type Equal } from "./equal.ts";

// The frame loop gives the public key event, so a view gets what the host sends.
check<Equal<KeyEvent, Extract<TermEvent, { type: "key" }>>>();

// A patch takes `null` to delete a field; a style does not.
const patch: StylePatch = { fg: null, bold: true, inherits: "title" };
// @ts-expect-error A style has no `null` field.
const style: Style = { fg: null };
// @ts-expect-error A color names the base palette or is an index, `#rrggbb`, or `reset`.
const color: Style = { fg: "red" };

declare const tui: Tui;
// A terminal part always has its surface, and the state of its server part has no type.
declare const ctx: TuiContext;
const got = ctx.tui;
check<Equal<typeof got, Tui>>();
check<Equal<ReturnType<typeof ctx.server.state>, unknown>>();
// @ts-expect-error `sessions` is a service of yuke: a plugin cannot provide it.
ctx.provide("sessions", ctx.get("sessions"));
// A watch takes an inline callback that returns no cleanup.
const watched = tui.widgets.addWatcher((mount) => {
  if (mount.widget.kind === "editor") mount.widget.caret = 0;
});
void [patch, style, color, got, watched];
