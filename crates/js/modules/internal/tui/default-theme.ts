/**
 * The `default` theme: the look of yuke. It is the default theme of kvik with the groups of the bundled views. It sits
 * below each `styles.add` and each other theme, so a theme or a plugin changes only what it names. Copy it to start a
 * theme. A plugin gives the look of its own groups with `styles.add`.
 */
import { DEFAULT_THEME as KVIK_THEME } from "kvik:internal/tui/default-theme";
import type { DefaultTheme } from "kvik:internal/tui/styles";
import type { Style } from "kvik:tui";

/** The style groups of the bundled views, the same on each background. */
const GROUPS: Readonly<Record<string, Style>> = {
  "chat.user": { fg: "surfaceFg", bg: "surface" },
  "chat.meta": { dim: true },
  "chat.title": { bold: true },
  "chat.subject": { fg: "accent" },
  "chat.thought": { dim: true, italic: true },
  "chat.error": { fg: "danger", bold: true },
  "chat.hint": { fg: "accent" },
  "chat.rule": { dim: true },
  "chat.command": { fg: "accent" },
  "chat.tool.output": { fg: "surfaceFg", dim: true },
  "chat.tool.pending": { bg: "pendingBg" },
  "chat.tool.failed": { bg: "errorBg" },
  "chat.diff.header": { bold: true },
  "chat.diff.gutter": { fg: "surfaceFg", dim: true },
  "chat.diff.add": { fg: "strongFg", bg: "diffAddBg" },
  "chat.diff.delete": { fg: "danger", bg: "diffDelBg" },
  "chat.diff.context": { fg: "surfaceFg", dim: true },
  bar: { dim: true },
  "toast.body": { fg: "surfaceFg", bg: "surface" },
  "toast.title": { bold: true },
  "toast.info": { inherits: "toast.body", fg: "accent" },
  "toast.warn": { inherits: "toast.body", fg: "warn" },
  "toast.error": { inherits: "toast.body", fg: "danger" },
  "plugins.title": { bold: true },
};

/** The default theme of kvik with the groups of the bundled views. */
export const DEFAULT_THEME: DefaultTheme = {
  dark: { ...KVIK_THEME.dark, groups: { ...KVIK_THEME.dark.groups, ...GROUPS } },
  light: { ...KVIK_THEME.light, groups: { ...KVIK_THEME.light.groups, ...GROUPS } },
};
