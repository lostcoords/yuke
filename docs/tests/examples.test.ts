import { assertEquals, createFrame, createHost, test, waitForSettled } from "yuke:test";
import * as hello from "../guide/examples/hello.js";
import * as lifecycle from "../guide/examples/lifecycle.js";
import * as counter from "../guide/examples/plugin.js";

test("the first plugin sends its notice from its command and key binding", async () => {
  using frame = createFrame({ width: 40, height: 10 });
  const tui = frame.surface("observer").tui;
  await using host = await createHost({ frame, plugins: [{ name: "hello", tui: hello }] });
  const commands = tui.commands.list().filter((command) => command.name === "hello:hi");
  assertEquals(
    commands.map((command) => [command.name, command.description, command.slash, command.enabled]),
    [["hello:hi", "Say hi", "hi", true]],
  );
  assertEquals(tui.commands.run("hello:hi"), true);
  frame.key("ctrl+g");
  await waitForSettled();
  assertEquals(
    host.notices.map((notice) => [notice.source, notice.text]),
    [
      ["hello", "hi from hello"],
      ["hello", "hi from hello"],
    ],
  );
  await host.close();
  assertEquals(tui.commands.run("hello:hi"), false);
});

test("the documented model tool counts words and rejects invalid arguments", async () => {
  await using host = await createHost({ plugins: [{ name: "counter", server: counter }] });
  const session = await host.openSession();
  const words = await session.call("count_words", { text: "  red\n green\tblue  " });
  const empty = await session.call("count_words", { text: "  " });
  const invalid = await session.call("count_words", { text: 7 });
  assertEquals([words.text, empty.text, invalid.isError], ["3", "0", true]);
});

test("the documented event listener reports the session that opens", async () => {
  await using host = await createHost({ plugins: [{ name: "lifecycle", server: lifecycle }] });
  const session = await host.openSession();
  await waitForSettled();
  assertEquals(
    host.notices.map((notice) => [notice.source, notice.text]),
    [["lifecycle", `Opened ${session.id}`]],
  );
});

test("the documented parts work together: the terminal part shows what the server part saves", async () => {
  using frame = createFrame({ width: 60, height: 3 });
  const tui = frame.surface("observer").tui;
  await using _host = await createHost({
    frame,
    plugins: [{ folder: `${import.meta.dirname}/../snippets/parts` }],
  });
  const shown = () => tui.status.list().map((item) => item.text);
  assertEquals(shown(), ["notes: 0"]);
  tui.commands.run("notes:add", "buy milk");
  await waitForSettled();
  assertEquals(shown(), ["notes: 1"]);
});
