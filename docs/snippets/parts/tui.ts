import type { TuiContext } from "yuke:plugins";
import type { Notes } from "./server.ts";

export async function apply(ctx: TuiContext): Promise<undefined> {
  const show = (notes: Notes): void => {
    ctx.tui.status.set("count", { text: `notes: ${notes.count}`, side: "right", order: 50 });
  };
  show((await ctx.server.request("count")) as Notes);

  ctx.tui.commands.add({
    name: "add",
    slash: "note",
    argumentHint: "<text>",
    description: "Save a note",
    run: async (text) => show((await ctx.server.request("add", text)) as Notes),
  });
  return undefined;
}
