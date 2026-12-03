// Type checks of `kvik:tui`: its runtime module matches its declaration, and its types keep their rules.
// `tsc -p crates/kvik-tui/tsconfig.json` runs them; nothing executes this file.

import type { TermEvent } from "kvik:internal/term";
import type { KeyEvent, Style, StylePatch } from "kvik:tui";
import type { Conforms } from "../../kvik/type-tests/conforms.ts";
import { check, type Equal } from "../../kvik/type-tests/equal.ts";
import type * as Tui from "../modules/runtime/tui.ts";

check<Conforms<typeof Tui, typeof import("kvik:tui")>>();

// The frame loop gives the public key event, so a view gets what the host sends.
check<Equal<KeyEvent, Extract<TermEvent, { type: "key" }>>>();

// A patch takes `null` to delete a field; a style does not.
const patch: StylePatch = { fg: null, bold: true, inherits: "title" };
// @ts-expect-error A style has no `null` field.
const style: Style = { fg: null };
// @ts-expect-error A color names the base palette or is an index, `#rrggbb`, or `reset`.
const color: Style = { fg: "red" };
void [patch, style, color];
