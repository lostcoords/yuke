import type { TuiContext } from "yuke:plugins";

export function apply(ctx: TuiContext): undefined {
  const tui = ctx.tui;
  let undo = (): void => {};
  const look = (): void => {
    undo();
    undo = tui.styles.theme === "nord" ? tui.styles.add({ "notes.title": { fg: "#ebcb8b" } }) : () => {};
  };
  look();
  ctx.addListener("theme.changed", look);
  return undefined;
}
