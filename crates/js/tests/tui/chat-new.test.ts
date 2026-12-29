// The command `new` of the bundled chat: the chat lets go of its session, shows the empty header, and opens a new
// session in the folder of the session before.

import { writeTextFile } from "yuke:fs";
import { assertEquals, createFrame, folder, test, waitForSettled } from "yuke:test";
import { commit, fakeSessions, loadChat, openChat, replies } from "./chat.ts";

/** Save the pick `p/m` at the level high, so a send needs no picker. */
async function savedPick(): Promise<void> {
  await writeTextFile("choice.json", '{"model":{"provider":"p","model":"m"},"reasoning":"high"}', {
    folder: folder(),
  });
}

/** The status items of `chat` as key and text. */
function items(chat: Awaited<ReturnType<typeof loadChat>>): string[][] {
  return chat.tui.status.list().map((item) => [item.id, item.text]);
}

/** A session in `/w` with one answer, so the bar shows a context item. */
const SAVED = [
  ...replies(1),
  commit(2, [{ kind: "assistantText", text: "old answer" }], {
    answer: {
      origin: { model: "m", baseUrl: "https://p" },
      usage: { input: 3000, output: 200 },
      finishReason: "stop",
    },
  }),
];

test("/new empties the chat, ends the old handle, opens a new root, and shows the header with the saved model and the old folder", async () => {
  await savedPick();
  using ready = await openChat({ width: 80, height: 20 }, fakeSessions(SAVED), { folder: "/start", sessionId: "s1" });
  const { frame, chat } = ready;
  await waitForSettled();
  const before = items(chat);
  frame.key("/ n e w enter");
  await waitForSettled();
  frame.draw();
  const shown = frame.text();

  assertEquals(
    [
      before,
      items(chat),
      chat.chat.sessionId(),
      chat.opened.map((open) => [open.id, open.signal.aborted]),
      shown.includes("old answer"),
      shown.includes("m high · /w"),
      chat.notices,
    ],
    [
      [
        ["chat:folder", "/w"],
        ["chat:model", "m default"],
        ["chat:context", "3.2k tokens"],
      ],
      [
        ["chat:folder", "/w"],
        ["chat:model", "m high"],
      ],
      "s-new",
      [
        ["s1", true],
        ["s-new", false],
      ],
      false,
      true,
      [],
    ],
  );
});

test("the next message after /new creates a session in the folder of the old session", async () => {
  await savedPick();
  const sessions = fakeSessions(SAVED);
  using ready = await openChat({ width: 80, height: 20 }, sessions, { folder: "/start", sessionId: "s1" });
  const { frame, chat } = ready;
  await waitForSettled();
  frame.key("/ n e w enter");
  await waitForSettled();
  frame.key("h i enter");
  await waitForSettled();

  assertEquals(
    [sessions.created.map((settings) => settings.folder), chat.opened.map((open) => open.id), sessions.inputs],
    [["/w"], ["s1", "s-new"], [[{ kind: "userText", text: "hi" }]]],
  );
});

test("a reload after /new without a saved choice keeps the folder of the old session", async () => {
  using before = createFrame({ width: 80, height: 20 }, undefined, { folder: "/start", sessionId: "s1" });
  await loadChat(before, fakeSessions(SAVED));
  before.start();
  await waitForSettled();
  before.key("/ n e w enter");
  await waitForSettled();
  const snapshot = before.snapshot();
  using after = createFrame({ width: 80, height: 20 }, undefined, { folder: "/start" });
  const sessions = fakeSessions();
  const chat = await loadChat(after, sessions);
  after.start(snapshot);
  await waitForSettled();
  const shown = items(chat).find((item) => item[0] === "chat:folder");
  after.key("h i enter");
  await waitForSettled();
  after.key("enter");
  await waitForSettled();
  after.key("h i g h enter");
  await waitForSettled();

  assertEquals([shown, sessions.created.map((settings) => settings.folder)], [["chat:folder", "/w"], ["/w"]]);
});

test("ctrl+k n empties a draft", async () => {
  using ready = await openChat({ width: 80, height: 20 }, fakeSessions(SAVED), { folder: "/start", sessionId: "s1" });
  const { frame, chat } = ready;
  await waitForSettled();
  frame.paste("half a thought");
  frame.key("ctrl+k n");
  await waitForSettled();
  frame.draw();

  assertEquals([chat.chat.sessionId(), frame.rows().at(-2)], [undefined, "Message…"]);
});

test("a chat with a root lists /new, and a chat without one does not", async () => {
  using ready = await openChat({ width: 80, height: 20 }, fakeSessions(SAVED), { folder: "/start", sessionId: "s1" });
  const { frame } = ready;
  await waitForSettled();
  frame.key("/ n e");
  frame.draw();
  const listed = frame.rows().some((text) => text.startsWith(" /new"));
  frame.key("backspace backspace backspace");
  frame.key("ctrl+k n");
  await waitForSettled();
  frame.key("/ n e");
  frame.draw();

  assertEquals([listed, frame.rows().some((text) => text.startsWith(" /new"))], [true, false]);
});

test("ctrl+k n during a send keeps the session and its handle", async () => {
  const sessions = fakeSessions(SAVED);
  using ready = await openChat({ width: 80, height: 20 }, sessions, { folder: "/start", sessionId: "s1" });
  const { frame, chat } = ready;
  await waitForSettled();
  const { promise, resolve } = Promise.withResolvers<void>();
  sessions.state.accept = promise;
  frame.key("h i enter");
  await waitForSettled();
  frame.key("ctrl+k n");
  resolve();
  await waitForSettled();

  assertEquals(
    [chat.chat.sessionId(), chat.opened.map((open) => [open.id, open.signal.aborted])],
    ["s1", [["s1", false]]],
  );
});

test("/new during the first open of the chat shows a new session and not the one that still loads", async () => {
  await savedPick();
  const sessions = fakeSessions(SAVED);
  const load = Promise.withResolvers<void>();
  const open = sessions.open;
  sessions.open = async (id, options) => {
    if (id === "s1") await load.promise;
    options.signal.throwIfAborted();
    return open(id, options);
  };
  using ready = await openChat({ width: 80, height: 20 }, sessions, { folder: "/start", sessionId: "s1" });
  const { frame, chat } = ready;
  await waitForSettled();
  frame.key("/ n e w enter");
  await waitForSettled();
  load.resolve();
  await waitForSettled();
  frame.key("h i enter");
  await waitForSettled();

  assertEquals(
    [chat.chat.sessionId(), chat.opened.map((entry) => entry.id), sessions.closes, sessions.inputs, chat.notices],
    ["s-new", ["s-new"], ["s1"], [[{ kind: "userText", text: "hi" }]], []],
  );
});

test("after a reload, a message to a session that is gone starts a new one in the folder of that session", async () => {
  await savedPick();
  using before = createFrame({ width: 80, height: 20 }, undefined, { folder: "/start", sessionId: "s1" });
  await loadChat(before, fakeSessions());
  before.start();
  await waitForSettled();
  const snapshot = before.snapshot();
  using after = createFrame({ width: 80, height: 20 }, undefined, { folder: "/start" });
  const sessions = fakeSessions();
  sessions.state.openFails = 2;
  const chat = await loadChat(after, sessions);
  after.start(snapshot);
  await waitForSettled();
  after.key("h i enter");
  await waitForSettled();

  assertEquals(
    [chat.chat.sessionId(), sessions.created.map((settings) => settings.folder), sessions.inputs, chat.notices],
    ["s-new", ["/w"], [[{ kind: "userText", text: "hi" }]], ["error The session s1 did not open: Error: busy"]],
  );
});
