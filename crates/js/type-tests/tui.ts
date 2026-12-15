// Type checks of `yuke:tui`. `tsc -p crates/js/tsconfig.json` runs them; nothing executes this file.

import type { PluginContext } from "yuke:plugins";
import type { Tui } from "yuke:tui";
import { check, type Equal } from "./equal.ts";

declare const tui: Tui;
// `get("tui")` can be `undefined` outside the terminal interface, so a plugin must check it.
declare const ctx: PluginContext;
const got = ctx.get("tui");
check<Equal<typeof got, Tui | undefined>>();
// @ts-expect-error `tui` is a service of yuke: a plugin cannot provide it.
ctx.provide("tui", tui);
// A watch takes an inline callback that returns no cleanup.
const watched = tui.widgets.addWatcher((mount) => {
  if (mount.widget.kind === "editor") mount.widget.caret = 0;
});
void [got, watched];
