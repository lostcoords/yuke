/** The boot of the terminal interface of yuke: the core of kvik with the look, the notices, and the reload of yuke. */

import { term } from "kvik:internal/term";
import { startCore } from "kvik:internal/tui/boot";
import { CORE } from "kvik:internal/tui/core";
import { announce } from "yuke:internal/facts";
import { clipboardReadImage, tuiStartup } from "yuke:internal/native";
import { DEFAULT_THEME } from "yuke:internal/tui/default-theme";
import { pluginSurface, setSurfaces } from "yuke:internal/tui/host";
import type { NoticeParams } from "yuke:protocol";

const core = startCore({
  defaultTheme: DEFAULT_THEME,
  readImage: async () => {
    const bytes = await clipboardReadImage();
    return bytes === undefined ? undefined : Object.freeze({ bytes, mimeType: "image/png" });
  },
  onHostValue: (value) => {
    // yuke sends `HostValue` of `crates/yuke/src/tui.rs`.
    const sent = value as { readonly kind: "notice"; readonly notice: NoticeParams };
    if (sent.kind === "notice") core.notices.add(sent.notice);
  },
});

core.addThemeListener((change) => announce("theme.changed", change));
core.commands.add({
  name: `${CORE}:reload`,
  description: "Reload the plugins",
  slash: "reload",
  run: () => term.askHost({ kind: "reload", snapshot: core.snapshot() }),
});
const startup = tuiStartup();
setSurfaces((owner, signal) => pluginSurface(core, owner, signal, startup));
