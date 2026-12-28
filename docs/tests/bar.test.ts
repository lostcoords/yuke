import type { TuiContext } from "yuke:plugins";
import { assertEquals, createFrame, createHost, test } from "yuke:test";

/** The terminal part under test. A test of your plugin gives `{ folder: "PATH" }` in place of its exports. */
const mode = {
  apply(ctx: TuiContext): undefined {
    ctx.tui.status.set("mode", { text: "NORMAL", side: "left", order: 1 });
    return undefined;
  },
};

test("the bar shows the mode of the plugin", async () => {
  using frame = createFrame({ width: 40, height: 3 });
  await using _host = await createHost({ frame, plugins: [{ bundled: "bar" }, { name: "mode", tui: mode }] });
  assertEquals(frame.rows().at(-1)?.trim(), "NORMAL");
});
