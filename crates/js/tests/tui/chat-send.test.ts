// The composer of the bundled chat: the first send, the model picker, a refused input, long pastes, the messages of
// the user, the strip and the recall of waiting messages, and the keys of a chat.

import { mkdir, readTextFile, writeTextFile } from "yuke:fs";
import type { Block, ListCatalogResult, SessionUpdate, StoredEvent } from "yuke:protocol";
import { assert, assertEquals, createFrame, folder, test, waitForSettled } from "yuke:test";
import type { EditorState } from "yuke:tui";
import {
  CATALOG,
  commit,
  composerOf,
  fakeSessions,
  loadChat,
  openChat,
  replies,
  row,
  SETTINGS,
  transcriptRows,
} from "./chat.ts";

/** The update of the accepted input `id` with `content`, of the user, or a notification of the plugin `ci`. */
function accepted(id: number, content: Block[], source: "user" | "plugin" = "user"): SessionUpdate {
  return {
    kind: "inputAccepted",
    inputId: id,
    input:
      source === "user"
        ? { source: { kind: "user" }, kind: "message", content }
        : { source: { kind: "plugin", name: "ci" }, kind: "notification", content },
  };
}

/** The text and the spans of `state`. */
function draft(state: EditorState): [string, [number, number, string][]] {
  return [state.text, state.spans.map((span) => [span.from, span.to, span.label])];
}

test("a saved choice skips the picker on the first send and sends the draft", async () => {
  await writeTextFile("choice.json", '{"model":{"provider":"p","model":"m"},"reasoning":"high"}', {
    folder: folder(),
  });
  const startup = { folder: "/launch" };
  using frame = createFrame({ width: 30, height: 6 }, undefined, startup);
  const sessions = fakeSessions();
  const chat = await loadChat(frame, sessions);
  frame.start();
  frame.paste("hello");
  frame.key("enter");
  await waitForSettled();
  assertEquals(sessions.created, [
    {
      model: { provider: "p", model: "m" },
      settings: {
        reasoning: { effort: "high" },
        toolChoice: "auto",
      },
      folder: "/launch",
    },
  ]);
  assertEquals(
    [sessions.opened.map((open) => open.id), sessions.inputs, composerOf(chat).state.text],
    [["s-new"], [[{ kind: "userText", text: "hello" }]], ""],
  );
  frame.draw();
  assertEquals(JSON.parse(frame.snapshot()).main.state.session, "s-new");
  assertEquals(chat.transcript().document.id, "session:s-new");
});

test("without a saved choice the first send asks for the model and level, and a cancel keeps the draft", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 30, height: 14 }, sessions, { folder: "/launch" });
  const { frame, chat } = ready;
  frame.paste("hi");
  frame.key("enter");
  await waitForSettled();
  frame.draw();
  assertEquals(frame.rows().includes("p/m"), true);
  frame.key("enter");
  await waitForSettled();
  frame.draw();
  assertEquals(
    frame.rows().filter((row) => row === "off" || row === "high" || row === "default"),
    ["default", "off", "high"],
  );
  frame.key("esc");
  await waitForSettled();
  assertEquals([sessions.created, composerOf(chat).state.text], [[], "hi"]);
  frame.key("enter");
  await waitForSettled();
  frame.draw();
  assertEquals(frame.rows().includes("p/m"), true);
  frame.key("enter");
  await waitForSettled();
  frame.key("down down");
  frame.key("enter");
  await waitForSettled();
  assertEquals(
    [sessions.created.map((settings) => settings.settings.reasoning), sessions.inputs],
    [[{ effort: "high" }], [[{ kind: "userText", text: "hi" }]]],
  );
  assertEquals(JSON.parse(await readTextFile("choice.json", { folder: folder() })), {
    model: { provider: "p", model: "m" },
    reasoning: "high",
  });
  assertEquals(chat.notices, []);
});

for (const choice of [
  { model: { provider: "p", model: "gone" }, reasoning: "high" },
  { model: { provider: "p", model: "m" }, reasoning: "low" },
  { reasoning: "high" },
]) {
  test(`a stale choice ${JSON.stringify(choice)} opens the picker without a notice`, async () => {
    await writeTextFile("choice.json", JSON.stringify(choice), { folder: folder() });
    const sessions = fakeSessions();
    using ready = await openChat({ width: 30, height: 14 }, sessions, { folder: "/launch" });
    const { frame, chat } = ready;
    frame.paste("hi");
    frame.key("enter");
    await waitForSettled();
    frame.draw();
    assertEquals([frame.rows().includes("p/m"), chat.notices, composerOf(chat).state.text], [true, [], "hi"]);
    frame.key("enter");
    await waitForSettled();
    frame.key("enter");
    await waitForSettled();
    assertEquals(
      [sessions.created.map((settings) => [settings.model, settings.settings.reasoning]), sessions.inputs],
      [[[{ provider: "p", model: "m" }, {}]], [[{ kind: "userText", text: "hi" }]]],
    );
    assertEquals(JSON.parse(await readTextFile("choice.json", { folder: folder() })), {
      model: { provider: "p", model: "m" },
      reasoning: "default",
    });
  });
}

for (const failure of ["read", "parse"]) {
  test(`a choice file ${failure} failure gives one notice and opens the picker`, async () => {
    if (failure === "read") await mkdir("choice.json", { folder: folder() });
    else await writeTextFile("choice.json", "{", { folder: folder() });
    using ready = await openChat({ width: 30, height: 14 }, undefined, { folder: "/launch" });
    const { frame, chat } = ready;
    frame.paste("hi");
    frame.key("enter");
    await waitForSettled();
    frame.draw();
    assertEquals(
      [
        frame.rows().includes("p/m"),
        chat.notices.length,
        chat.notices[0]?.startsWith("error The model choice did not load:"),
      ],
      [true, 1, true],
    );
  });
}

test("a choice that does not save gives a notice and the send goes on", async () => {
  await mkdir("choice.json", { folder: folder() });
  const sessions = fakeSessions();
  using ready = await openChat({ width: 30, height: 14 }, sessions, { folder: "/launch" });
  const { frame, chat } = ready;
  frame.paste("hi");
  frame.key("enter");
  await waitForSettled();
  frame.draw();
  assertEquals(frame.rows().includes("p/m"), true);
  frame.key("enter");
  await waitForSettled();
  frame.key("enter");
  await waitForSettled();
  // A chat without a session shows no pick, because yuke could not save the pick.
  chat.tui.commands.run("chat:new");
  await waitForSettled();
  frame.draw();
  assertEquals(
    [
      chat.notices.map((notice) => notice.split(":")[0]),
      sessions.inputs,
      chat.tui.status.list().some((item) => item.id === "chat:model"),
    ],
    [
      ["error The model choice did not load", "error yuke could not save the model choice"],
      [[{ kind: "userText", text: "hi" }]],
      false,
    ],
  );
});

test("a refused input comes back above the newer text with the spans of both, and Enter waits for the first send", async () => {
  using frame = createFrame({ width: 40, height: 6 }, undefined, { folder: "/w", sessionId: "s1" });
  const sessions = fakeSessions();
  const refuse = Promise.withResolvers<void>();
  sessions.state.accept = refuse.promise;
  const chat = await loadChat(frame, sessions);
  frame.start();
  await waitForSettled();
  frame.paste("first");
  frame.key("enter");
  await waitForSettled();
  frame.paste("x".repeat(301));
  frame.key("enter");
  await waitForSettled();
  assertEquals([sessions.inputs.length, composerOf(chat).state.text.length], [1, 301]);
  refuse.reject(new Error("full"));
  await waitForSettled();
  assertEquals(draft(composerOf(chat).state), [`first\n${"x".repeat(301)}`, [[6, 307, "[Pasted text · 301 chars]"]]]);
  assertEquals(chat.notices, ["error yuke could not send the message: Error: full"]);
});

test("an accepted input followed by a failed turn does not come back", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 30, height: 6 }, sessions);
  const { frame, chat } = ready;
  frame.paste("go");
  frame.key("enter");
  await waitForSettled();
  assertEquals([sessions.inputs, composerOf(chat).state.text], [[[{ kind: "userText", text: "go" }]], ""]);
  sessions.push(commit(2, [], { end: { kind: "failed", error: "boom", durationMs: 0 } }));
  await waitForSettled();
  frame.draw();
  assertEquals([composerOf(chat).state.text, chat.notices], ["", []]);
});

test("a chat whose open failed opens its session again at the next send", async () => {
  using frame = createFrame({ width: 30, height: 6 }, undefined, { folder: "/w", sessionId: "s1" });
  const sessions = fakeSessions();
  sessions.state.openFails = 1;
  const chat = await loadChat(frame, sessions);
  frame.start();
  await waitForSettled();
  frame.paste("again");
  frame.key("enter");
  await waitForSettled();
  assertEquals(
    [sessions.opened.map((open) => open.id), sessions.inputs, chat.notices],
    [["s1", "s1"], [[{ kind: "userText", text: "again" }]], ["error The session s1 did not open: Error: busy"]],
  );
});

test("a send with no ready provider names /login, opens no picker, and keeps the draft", async () => {
  using frame = createFrame({ width: 40, height: 14 }, undefined, { folder: "/launch" });
  const sessions = fakeSessions();
  const chat = await loadChat(frame, sessions, { list: async () => ({ providers: [] }) });
  frame.start();
  frame.paste("hi");
  frame.key("enter");
  await waitForSettled();
  assertEquals([sessions.created, composerOf(chat).state.text], [[], "hi"]);
  assertEquals(chat.notices, ["info No provider is ready: run /login"]);
});

test("a cancel of the model picker and a catalog that fails each keep the draft and create nothing", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 30, height: 14 }, sessions, { folder: "/launch" });
  const { frame, chat } = ready;
  frame.paste("hi");
  frame.key("enter");
  await waitForSettled();
  frame.draw();
  assertEquals(frame.rows().includes("p/m"), true);
  frame.key("esc");
  await waitForSettled();
  assertEquals([sessions.created, composerOf(chat).state.text], [[], "hi"]);
  using other = createFrame({ width: 30, height: 6 }, undefined, { folder: "/launch" });
  const failing = await loadChat(other, fakeSessions(), { list: () => Promise.reject(new Error("offline")) });
  other.start();
  other.paste("hi");
  other.key("enter");
  await waitForSettled();
  assertEquals(
    [composerOf(failing).state.text, failing.notices],
    ["hi", ["error The models did not load: Error: offline"]],
  );
});

test("the edges of a draft trim, and a paste over 300 characters shows a label and sends the whole text", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 40, height: 6 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  // A draft of white space sends nothing and stays.
  frame.paste("  ");
  frame.key("enter");
  await waitForSettled();
  assertEquals([sessions.inputs, composerOf(chat).state.text], [[], "  "]);
  // The edges of a draft trim, and the line ends inside it stay.
  frame.paste("\n hi\n\nthere \n\n");
  frame.key("enter");
  await waitForSettled();
  assertEquals(sessions.inputs, [[{ kind: "userText", text: "hi\n\nthere" }]]);
  frame.paste("a".repeat(300));
  assertEquals(composerOf(chat).state.spans, []);
  frame.key("ctrl+c");
  frame.paste("b".repeat(301));
  assertEquals(frame.rows().at(-2), "[Pasted text · 301 chars]");
  frame.key("enter");
  await waitForSettled();
  assertEquals(sessions.inputs.at(-1), [{ kind: "userText", text: "b".repeat(301) }]);
});

test("up in an empty composer shows the older messages of the user, down past the newest empties it, and an edit ends it", async () => {
  const user = { kind: "user" } as const;
  const message = (seq: number, text: string, source: "user" | "plugin" = "user"): StoredEvent => ({
    seq,
    kind: "commit",
    commit: { blocks: [{ kind: "userText", text: text }] },
    consumed: [
      {
        id: seq,
        source: source === "user" ? user : { kind: "plugin", name: "ci" },
        kind: source === "user" ? "message" : "notification",
        blockCount: 1,
      },
    ],
  });
  const saved: StoredEvent[] = [
    { seq: 1, kind: "settings", ...SETTINGS },
    message(2, "one"),
    message(3, "two"),
    message(4, "build done", "plugin"),
  ];
  using ready = await openChat({ width: 30, height: 12 }, fakeSessions(saved));
  const { frame, chat } = ready;
  const text = () => composerOf(chat).state.text;
  frame.key("up");
  assertEquals(text(), "two");
  frame.key("up");
  frame.key("up");
  assertEquals(text(), "one");
  frame.key("down");
  frame.key("down");
  assertEquals(text(), "");
  // A draft with text keeps the arrows for the caret.
  frame.paste("ab");
  frame.key("up");
  assertEquals(text(), "ab");
  frame.key("ctrl+c");
  frame.key("up");
  frame.paste("!");
  frame.key("down");
  assertEquals(text(), "two!");
});

test("ctrl+c clears the draft, then stops the turn, and esc drops the selection before it stops the turn", async () => {
  const saved: StoredEvent[] = [
    { seq: 1, kind: "settings", ...SETTINGS },
    commit(2, [{ kind: "assistantText", text: "hello" }]),
  ];
  const sessions = fakeSessions(saved);
  using ready = await openChat({ width: 20, height: 6 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  sessions.push({ kind: "state", state: "running" });
  frame.paste("draft");
  frame.key("ctrl+c");
  assertEquals([composerOf(chat).state.text, sessions.state.cancels], ["", 0]);
  frame.key("ctrl+c");
  assertEquals(sessions.state.cancels, 1);
  chat.transcript().selection = {
    anchor: { item: "2:0", section: "text", offset: 0 },
    head: { item: "2:0", section: "text", offset: 3 },
  };
  frame.key("esc");
  assertEquals([chat.transcript().selection, sessions.state.cancels], [undefined, 1]);
  frame.key("esc");
  assertEquals(sessions.state.cancels, 2);
});

test("ctrl+c twice with nothing to do quits, and a press that stops the turn or a late press does not", async () => {
  const sessions = fakeSessions([{ seq: 1, kind: "settings", ...SETTINGS }]);
  using ready = await openChat({ width: 40, height: 8 }, sessions);
  const { frame, chat } = ready;
  chat.tui.keys.add("ctrl+c ctrl+c", "core:quit");
  await waitForSettled();
  sessions.push({ kind: "state", state: "running" });
  frame.key("ctrl+c");
  sessions.push({ kind: "state", state: "idle" });
  frame.key("ctrl+c");
  frame.advance(1000);
  frame.key("ctrl+c");
  assertEquals([frame.quits.length, sessions.state.cancels, chat.tui.keys.pending()], [0, 1, "ctrl+c"]);
  frame.key("ctrl+c");
  assertEquals(frame.quits.length, 1);
});

test("page keys scroll the transcript, and a chat of one row keeps the composer", async () => {
  const saved: StoredEvent[] = [{ seq: 1, kind: "settings", ...SETTINGS }];
  for (let seq = 2; seq <= 20; seq += 1) saved.push(commit(seq, [{ kind: "assistantText", text: `reply ${seq}` }]));
  using ready = await openChat({ width: 20, height: 9 }, fakeSessions(saved));
  const { frame, chat } = ready;
  const bottom = chat.transcript().scroll.state.top;
  frame.key("pageup");
  assert(chat.transcript().scroll.state.top < bottom);
  frame.key("ctrl+home");
  assertEquals(transcriptRows(frame)[1], " reply 2");
  frame.key("ctrl+end");
  assertEquals(chat.transcript().scroll.state.top, bottom);
  frame.resize({ width: 20, height: 1 });
  assertEquals(frame.rows(), ["Message…"]);
});

test("a refusal while the user browses the messages ends the browse, so down keeps the restored draft", async () => {
  const saved: StoredEvent[] = [
    { seq: 1, kind: "settings", ...SETTINGS },
    {
      seq: 2,
      kind: "commit",
      commit: { blocks: [{ kind: "userText", text: "old" }] },
      consumed: [{ id: 1, source: { kind: "user" }, kind: "message", blockCount: 1 }],
    },
  ];
  using frame = createFrame({ width: 30, height: 8 }, undefined, { folder: "/w", sessionId: "s1" });
  const sessions = fakeSessions(saved);
  const refuse = Promise.withResolvers<void>();
  sessions.state.accept = refuse.promise;
  const chat = await loadChat(frame, sessions);
  frame.start();
  await waitForSettled();
  frame.paste("first");
  frame.key("enter");
  await waitForSettled();
  frame.key("up");
  assertEquals(composerOf(chat).state.text, "old");
  refuse.reject(new Error("full"));
  await waitForSettled();
  frame.key("down");
  assertEquals(composerOf(chat).state.text, "first\nold");
});

test("ctrl+k m in a new chat saves a new choice and gives it to the root of the start", async () => {
  await writeTextFile("choice.json", '{"model":{"provider":"p","model":"m"},"reasoning":"off"}', { folder: folder() });
  const startup = { folder: "/launch" };
  using frame = createFrame({ width: 30, height: 14 }, undefined, startup);
  const sessions = fakeSessions();
  const chat = await loadChat(frame, sessions);
  frame.start();
  frame.key("ctrl+k m");
  await waitForSettled();
  frame.draw();
  assertEquals(frame.rows().includes("p/m"), true);
  frame.key("down");
  frame.key("enter");
  await waitForSettled();
  frame.draw();
  assertEquals(frame.rows().includes("low"), true);
  // A send while the picker is open does nothing.
  chat.tui.commands.run("chat:send");
  frame.key("down");
  frame.key("enter");
  await waitForSettled();
  assertEquals(
    chat.tui.status.list().some((item) => item.id === "chat:model" && item.text === "n low"),
    true,
  );
  assertEquals(JSON.parse(await readTextFile("choice.json", { folder: folder() })), {
    model: { provider: "p", model: "n" },
    reasoning: "low",
  });
  frame.paste("hi");
  frame.key("enter");
  await waitForSettled();
  assertEquals(
    [
      sessions.created.map((settings) => [settings.model, settings.folder]),
      sessions.changes.map((settings) => [settings.model, settings.settings.reasoning, settings.folder]),
      sessions.inputs,
    ],
    [
      [[{ provider: "p", model: "m" }, "/launch"]],
      [[{ provider: "p", model: "n" }, { effort: "low" }, "/launch"]],
      [[{ kind: "userText", text: "hi" }]],
    ],
  );
});

test("ctrl+k m in a chat with a session changes its model and level and keeps its other settings", async () => {
  const sessions = fakeSessions([{ seq: 1, kind: "settings", ...SETTINGS }]);
  using ready = await openChat({ width: 30, height: 14 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  // The session has its own folder, model, and output limit, so the change must keep the first and the last.
  const own = {
    model: { provider: "q", model: "n" },
    settings: { ...SETTINGS.settings, maxOutputTokens: 1000 },
    folder: "/session",
  };
  sessions.push({ seq: 2, kind: "settings", ...own });
  frame.key("ctrl+k m");
  await waitForSettled();
  frame.key("enter");
  await waitForSettled();
  frame.key("enter");
  await waitForSettled();
  assertEquals(sessions.changes, [
    {
      model: { provider: "p", model: "m" },
      settings: { ...own.settings, reasoning: {} },
      folder: "/session",
    },
  ]);
  // A refused change gives one notice.
  sessions.state.refuseSettings = true;
  frame.key("ctrl+k m");
  await waitForSettled();
  frame.key("enter");
  await waitForSettled();
  frame.key("enter");
  await waitForSettled();
  assertEquals(chat.notices, ["error yuke could not change the model: Error: a turn runs"]);
});

test("a slash word lists the matching commands above the composer, and enter runs the selected one", async () => {
  using frame = createFrame({ width: 60, height: 14 });
  const chat = await loadChat(frame);
  frame.start();
  const composer = composerOf(chat);
  frame.key("/ m o d e l");
  frame.draw();
  const listed = frame.rows().slice(-4, -3);
  frame.key("enter");
  await waitForSettled();
  frame.draw();
  assertEquals([listed[0]?.startsWith(" /model"), frame.rows().includes("p/m"), composer.state.text], [true, true, ""]);
});

test("up and down move through the enabled commands, and enter runs the selected one", async () => {
  using frame = createFrame({ width: 60, height: 14 });
  const chat = await loadChat(frame);
  const ran: string[] = [];
  chat.tui.commands.add({ name: "alp0", slash: "alp0", run: () => {}, enabled: () => false });
  chat.tui.commands.add({
    name: "alpha",
    slash: "alpha",
    run: () => {
      ran.push("alpha");
    },
  });
  chat.tui.commands.add({
    name: "alpine",
    slash: "alpine",
    run: () => {
      ran.push("alpine");
    },
  });
  frame.start();
  frame.key("/ a l p");
  frame.key("up");
  frame.key("down");
  frame.key("enter");
  assertEquals([ran, composerOf(chat).state.text], [["alpine"], ""]);
});

test("the word of a draft that runs a command has the command style in the composer", async () => {
  using frame = createFrame({ width: 60, height: 14 });
  const chat = await loadChat(frame);
  chat.tui.styles.add({ "chat.command": { fg: 5 } });
  chat.tui.commands.add({ name: "pick", slash: "mode", argumentHint: "<name>", run: () => {} });
  chat.tui.commands.add({ name: "off", slash: "off", run: () => {}, enabled: () => false });
  frame.start();
  const composer = composerOf(chat);
  /** The foreground of the cell `offset` of `draft` in the composer row, the last row that shows it. */
  const fgAt = (draft: string, offset: number) => {
    composer.reset({ text: draft, selection: { anchor: draft.length, head: draft.length }, spans: [] });
    const shown = frame.rows();
    const drawn = frame.frame;
    const row = shown.findLastIndex((text) => text.includes(draft));
    return drawn.cells[row]?.[(shown[row] ?? "").indexOf(draft) + offset]?.style.fg;
  };
  const styled = ["/mode", "/mode fast"].map((draft) => fgAt(draft, 0));
  // The text after the word, a part of a word, a disabled command, and an unknown word have no command style.
  const plain = [fgAt("/mode fast", 6), fgAt("/mo", 0), fgAt("/off", 0), fgAt("/nothing", 0)];
  assertEquals(
    [styled, plain.map((fg) => fg === 5)],
    [
      [5, 5],
      [false, false, false, false],
    ],
  );
});

test("a command that gives false keeps its slash draft, and a command that runs empties it", async () => {
  using frame = createFrame({ width: 60, height: 14 });
  const chat = await loadChat(frame);
  let refuse = true;
  chat.tui.commands.add({ name: "ask", slash: "ask", argumentHint: "<text>", run: () => (refuse ? false : undefined) });
  frame.start();
  frame.paste("/ask why");
  frame.key("enter");
  assertEquals(composerOf(chat).state.text, "/ask why");
  refuse = false;
  frame.key("enter");
  assertEquals(composerOf(chat).state.text, "");
});

test("a question in the place of the composer hides the commands", async () => {
  using frame = createFrame({ width: 60, height: 14 }, undefined, { folder: "/w", sessionId: "s1" });
  const sessions = fakeSessions(replies(2));
  const chat = await loadChat(frame, sessions);
  chat.tui.commands.add({ name: "alpha", slash: "alpha", run: () => {} });
  frame.start();
  await waitForSettled();
  const listed = (): boolean => frame.find("/alpha") !== undefined;
  frame.key("/ a l p");
  const before = listed();
  sessions.push({
    kind: "interactionRequested",
    interactionId: 1,
    source: "guard",
    request: {
      kind: "questions",
      questions: [{ id: "go", header: "Go", question: "Go?", options: [{ label: "Yes" }, { label: "No" }] }],
    },
  });
  assertEquals([before, listed()], [true, false]);
});

test("esc hides the commands until the draft changes, and a draft with no command sends as a message", async () => {
  const sessions = fakeSessions(replies(2));
  using ready = await openChat({ width: 60, height: 14 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  const listed = (): boolean => frame.find("/model") !== undefined;
  frame.key("/ m o");
  frame.key("esc");
  const hidden = [listed(), composerOf(chat).state.text];
  frame.key("ctrl+c");
  frame.key("/ m o");
  const back = listed();
  frame.key("ctrl+c");
  frame.paste("/etc/hosts is wrong");
  const path = listed();
  frame.key("enter");
  await waitForSettled();
  assertEquals(
    [hidden, back, path, sessions.inputs],
    [[false, "/mo"], true, false, [[{ kind: "userText", text: "/etc/hosts is wrong" }]]],
  );
});

test("the commands of the chat are disabled while another plugin shows the main view", async () => {
  using frame = createFrame({ width: 30, height: 6 });
  const chat = await loadChat(frame);
  frame.start();
  const enabled = (): boolean[] =>
    chat.tui.commands
      .list()
      .filter((command) => command.name === "chat:model")
      .map((command) => command.enabled);
  const before = enabled();
  frame.surface("notes").tui.setMain(() => ({ draw() {} }));
  frame.draw();
  assertEquals([before, enabled()], [[true], [false]]);
});

test("the strip shows the waiting messages of the user oldest first, cut to one row, and no input of a plugin", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 24, height: 9 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  sessions.push(accepted(5, [{ kind: "userText", text: "fix the test" }]));
  sessions.push(accepted(6, [{ kind: "userText", text: "CI failed" }], "plugin"));
  sessions.push(accepted(7, [{ kind: "userText", text: "and the docs\nthen push them" }]));
  frame.draw();
  assertEquals(frame.rows().slice(3), [
    "",
    " fix the test",
    " and the docs th… ↑ edit",
    "────────────────────────",
    "Message…",
    "────────────────────────",
  ]);
  // The transcript gives the strip its rows.
  assertEquals(chat.transcript().scroll.state.height, 3);
});

test("up recalls the newest waiting message with its images, the next up puts the older one above, and an edit or a caret move ends it", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 30, height: 10 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  const media = { blob: { digest: "abc", len: 3 }, mimeType: "image/png" };
  sessions.push(accepted(1, [{ kind: "userText", text: "first" }]));
  sessions.push(accepted(3, [{ kind: "userText", text: "zero" }]));
  sessions.push(accepted(5, [{ kind: "userText", text: "one" }]));
  sessions.push(accepted(6, [{ kind: "userText", text: "CI failed" }], "plugin"));
  sessions.push(
    accepted(9, [
      { kind: "userText", text: "see " },
      { kind: "media", ...media },
    ]),
  );
  frame.key("up");
  await waitForSettled();
  const recalled = draft(composerOf(chat).state);
  // The image span keeps the blob of the recalled input, not only its label.
  const span = composerOf(chat).state.spans[0];
  const blob = span?.kind === "image" ? span.media : undefined;
  frame.key("up");
  await waitForSettled();
  assertEquals(
    [recalled, blob, draft(composerOf(chat).state), sessions.removals],
    [["see \uFFFC", [[4, 5, "[image 1]"]]], media, ["one\nsee \uFFFC", [[8, 9, "[image 1]"]]], [9, 5]],
  );
  // An edit ends the recall, so up moves the caret, and the older message waits on.
  frame.paste("!");
  frame.key("up");
  await waitForSettled();
  frame.draw();
  assertEquals(
    [sessions.removals, frame.find("CI failed") !== undefined, frame.rows().at(-5)],
    [[9, 5], false, `${" zero".padEnd(23)} ↑ edit`],
  );
  // A caret move ends a recall too.
  frame.key("ctrl+c");
  frame.key("up");
  await waitForSettled();
  frame.key("left up");
  await waitForSettled();
  assertEquals([composerOf(chat).state.text, sessions.removals], ["zero", [9, 5, 3]]);
});

test("a message that a turn took stays sent and the next up recalls an older one, up during a recall does nothing, and text typed meanwhile stays", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 30, height: 10 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  sessions.push(accepted(3, [{ kind: "userText", text: "zero" }]));
  sessions.push(accepted(5, [{ kind: "userText", text: "one" }]));
  sessions.state.removed = false;
  frame.key("up");
  await waitForSettled();
  assertEquals([composerOf(chat).state.text, chat.notices], ["", ["info The turn already has the message"]]);
  // The next up goes on with the older message, so it never asks for the sent one again.
  sessions.state.removed = true;
  const { promise, resolve } = Promise.withResolvers<void>();
  sessions.state.removal = promise;
  frame.key("up");
  frame.key("up");
  frame.paste("x");
  resolve();
  await waitForSettled();
  assertEquals([composerOf(chat).state.text, sessions.removals], ["zero\nx", [5, 3]]);
});

test("up during a browse goes on with the history, and the end of the browse gives up to a recall", async () => {
  const saved: StoredEvent[] = [
    { seq: 1, kind: "settings", ...SETTINGS },
    {
      seq: 2,
      kind: "commit",
      commit: { blocks: [{ kind: "userText", text: "old" }] },
      consumed: [{ id: 2, source: { kind: "user" }, kind: "message", blockCount: 1 }],
    },
  ];
  const sessions = fakeSessions(saved);
  using ready = await openChat({ width: 30, height: 10 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  frame.key("up");
  sessions.push(accepted(7, [{ kind: "userText", text: "wait" }]));
  frame.key("up");
  await waitForSettled();
  const browsed = [composerOf(chat).state.text, [...sessions.removals]];
  frame.key("down up");
  await waitForSettled();
  assertEquals([browsed, composerOf(chat).state.text, sessions.removals], [["old", []], "wait", [7]]);
});

test("the strip keeps the newest messages when rows run out, and a failed recall keeps the composer", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 20, height: 5 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  for (const [id, text] of [
    [9, "c"],
    [3, "a"],
    [5, "b"],
  ] as const)
    sessions.push(accepted(id, [{ kind: "userText", text: text }]));
  frame.draw();
  const strip = frame.rows().slice(0, 2);
  sessions.state.removal = Promise.reject(new Error("disk"));
  frame.key("up");
  await waitForSettled();
  assertEquals(
    [strip, composerOf(chat).state.text, chat.notices],
    [[" b", `${" c".padEnd(13)} ↑ edit`], "", ["error yuke could not get the message back: Error: disk"]],
  );
});

const PNG = Object.freeze({ bytes: new Uint8Array([1, 2, 3]), mimeType: "image/png" as const });

test("ctrl+v puts the image of the clipboard at the caret with the next number, and a send keeps the order", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 40, height: 6 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  frame.clipboard = PNG;
  frame.paste("see ");
  frame.key("ctrl+v");
  await waitForSettled();
  frame.paste(" and ");
  frame.key("ctrl+v");
  await waitForSettled();
  const shown = draft(composerOf(chat).state);
  frame.key("enter");
  await waitForSettled();
  const media = (digest: string) => ({ kind: "media", blob: { digest, len: 3 }, mimeType: "image/png" });
  assertEquals(
    [shown, sessions.blobs, sessions.inputs],
    [
      [
        "see ￼ and ￼",
        [
          [4, 5, "[image 1]"],
          [10, 11, "[image 2]"],
        ],
      ],
      [
        [1, 2, 3],
        [1, 2, 3],
      ],
      [[{ kind: "userText", text: "see " }, media("d1"), { kind: "userText", text: " and " }, media("d2")]],
    ],
  );
});

test("ctrl+v without an image gives a notice, a failed store gives a notice, and a new chat creates its session first", async () => {
  await writeTextFile("choice.json", '{"model":{"provider":"p","model":"m"},"reasoning":"high"}', {
    folder: folder(),
  });
  const startup = { folder: "/w" };
  using frame = createFrame({ width: 40, height: 6 }, undefined, startup);
  const sessions = fakeSessions();
  const chat = await loadChat(frame, sessions);
  frame.start();
  frame.key("ctrl+v");
  await waitForSettled();
  const none = [...chat.notices];
  frame.clipboard = PNG;
  const store = Promise.withResolvers<void>();
  sessions.state.store = store.promise;
  frame.key("ctrl+v");
  await waitForSettled();
  assertEquals(sessions.blobs.length, 1);
  store.reject(new Error("disk full"));
  await waitForSettled();
  assertEquals(
    [
      none,
      chat.notices.slice(1),
      sessions.created.length,
      sessions.opened.map((open) => open.id),
      composerOf(chat).state.text,
    ],
    [
      ["info There is no image on the clipboard"],
      ["error yuke could not attach the image: Error: disk full"],
      1,
      ["s-new"],
      "",
    ],
  );
});

test("a cancel of the model picker during ctrl+v puts nothing in the composer", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 40, height: 14 }, sessions, { folder: "/w" });
  const { frame, chat } = ready;
  frame.clipboard = PNG;
  const composer = composerOf(chat);
  frame.key("ctrl+v");
  await waitForSettled();
  frame.draw();
  assertEquals(frame.rows().includes("p/m"), true);
  frame.key("esc");
  await waitForSettled();
  assertEquals([sessions.created.length, composer.state.text], [0, ""]);
});

test("text typed while the first send sets up the session goes with the message", async () => {
  await writeTextFile("choice.json", '{"model":{"provider":"p","model":"m"},"reasoning":"high"}', {
    folder: folder(),
  });
  const startup = { folder: "/w" };
  using frame = createFrame({ width: 40, height: 6 }, undefined, startup);
  const sessions = fakeSessions();
  const { promise, resolve } = Promise.withResolvers<ListCatalogResult>();
  let first = true;
  await loadChat(frame, sessions, {
    list: () => {
      if (!first) return promise;
      first = false;
      return Promise.resolve(CATALOG);
    },
  });
  frame.start();
  frame.paste("fix the ");
  frame.key("enter");
  frame.paste("test");
  resolve(CATALOG);
  await waitForSettled();
  assertEquals(sessions.inputs, [[{ kind: "userText", text: "fix the test" }]]);
});

test("ctrl+k m after a failed open gives the notice of the open only", async () => {
  using frame = createFrame({ width: 30, height: 14 }, undefined, { folder: "/w", sessionId: "s1" });
  const sessions = fakeSessions();
  // The store has the session, so the chat keeps it.
  sessions.rows.push(row("s1"));
  sessions.state.openFails = 2;
  const chat = await loadChat(frame, sessions);
  frame.start();
  await waitForSettled();
  frame.key("ctrl+k m");
  await waitForSettled();
  frame.key("enter");
  await waitForSettled();
  frame.key("enter");
  await waitForSettled();
  assertEquals(chat.notices, [
    "error The session s1 did not open: Error: busy",
    "error The session s1 did not open: Error: busy",
  ]);
});

test("an image whose store finishes after an edit goes where the caret is then", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 40, height: 6 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  frame.clipboard = PNG;
  const { promise, resolve } = Promise.withResolvers<void>();
  sessions.state.store = promise;
  frame.paste("ab");
  frame.key("ctrl+v");
  await waitForSettled();
  frame.key("home");
  frame.paste("x");
  resolve();
  await waitForSettled();
  assertEquals(draft(composerOf(chat).state), ["x\uFFFCab", [[1, 2, "[image 1]"]]]);
});

/** The draft that a reload of `frame` keeps now, or `undefined` while the reload waits. */
function keptDraft(frame: ReturnType<typeof createFrame>): string | undefined {
  return frame.waitForIdle() === undefined ? JSON.parse(frame.snapshot()).main.state.draft.text : undefined;
}

test("a reload waits for an image paste, and the chat takes keys meanwhile", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 40, height: 6 }, sessions);
  const { frame } = ready;
  await waitForSettled();
  frame.clipboard = PNG;
  const { promise, resolve } = Promise.withResolvers<void>();
  sessions.state.store = promise;
  frame.key("ctrl+v");
  // The read of the clipboard is a part of the paste.
  const reading = keptDraft(frame);
  await waitForSettled();
  const storing = keptDraft(frame);
  const wait = frame.waitForIdle();
  frame.paste("see ");
  resolve();
  await wait;
  assertEquals([reading, storing, keptDraft(frame)], [undefined, undefined, "see \uFFFC"]);
});

test("a reload waits for a recall, and not for an open picker", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 40, height: 14 }, sessions);
  const { frame } = ready;
  await waitForSettled();
  sessions.push(accepted(5, [{ kind: "userText", text: "one" }]));
  const { promise, resolve } = Promise.withResolvers<void>();
  sessions.state.removal = promise;
  frame.key("up");
  const recalling = keptDraft(frame);
  const wait = frame.waitForIdle();
  resolve();
  await wait;
  const recalled = keptDraft(frame);
  frame.key("ctrl+k m");
  await waitForSettled();
  assertEquals([recalling, recalled, keptDraft(frame)], [undefined, "one", "one"]);
});

/** The draft that a reload of `frame` keeps after its 5 seconds. */
async function cutDraft(frame: ReturnType<typeof createFrame>): Promise<string | undefined> {
  const wait = frame.waitForIdle();
  frame.advance(4999);
  assertEquals(keptDraft(frame), undefined);
  frame.advance(1);
  await wait;
  return keptDraft(frame);
}

test("a reload waits at most 5 seconds for a paste, and a notice tells the loss", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 40, height: 6 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  frame.clipboard = PNG;
  sessions.state.store = new Promise(() => {});
  frame.paste("see ");
  frame.key("ctrl+v");
  await waitForSettled();
  assertEquals(
    [await cutDraft(frame), chat.notices],
    ["see ", ["warn The reload ended the paste of the image: paste it again"]],
  );
});

test("a reload waits for a send, so the draft keeps a refused message", async () => {
  const sessions = fakeSessions();
  using ready = await openChat({ width: 40, height: 6 }, sessions);
  const { frame, chat } = ready;
  await waitForSettled();
  const { promise, reject } = Promise.withResolvers<void>();
  sessions.state.accept = promise;
  frame.paste("one");
  frame.key("enter");
  await waitForSettled();
  const sending = keptDraft(frame);
  const wait = frame.waitForIdle();
  reject(new Error("full"));
  await wait;
  assertEquals(
    [sending, keptDraft(frame), chat.notices],
    [undefined, "one", ["error yuke could not send the message: Error: full"]],
  );
});

test("a reload does not wait for the picker of a first send, whose text is still in the draft", async () => {
  using ready = await openChat({ width: 40, height: 14 }, undefined, { folder: "/w" });
  const { frame } = ready;
  frame.paste("one");
  frame.key("enter");
  await waitForSettled();
  frame.draw();
  assertEquals([frame.rows().includes("p/m"), keptDraft(frame)], [true, "one"]);
});

for (const move of ["send", "recall"] as const) {
  test(`the draft of a cut reload has the message of a ${move} that the server did not answer, and a notice tells it`, async () => {
    const sessions = fakeSessions();
    using ready = await openChat({ width: 40, height: 8 }, sessions);
    const { frame, chat } = ready;
    await waitForSettled();
    if (move === "send") {
      sessions.state.accept = new Promise(() => {});
      frame.paste("one");
      frame.key("enter");
    } else {
      sessions.push(accepted(5, [{ kind: "userText", text: "one" }]));
      sessions.state.removal = new Promise(() => {});
      frame.key("up");
    }
    await waitForSettled();
    frame.paste("two");
    const unsaved = frame.unsavedText();
    assertEquals(
      [await cutDraft(frame), unsaved, chat.notices, sessions.inputs.length],
      [
        "one\ntwo",
        "one\ntwo",
        [
          "warn The server did not answer for a message in time. The draft has the message, and the session can have it too: check it before you send",
        ],
        move === "send" ? 1 : 0,
      ],
    );
  });
}

test("an image whose session is gone leaves the draft with a notice, and the text goes with the next send", async () => {
  await writeTextFile("choice.json", '{"model":{"provider":"p","model":"m"},"reasoning":"high"}', {
    folder: folder(),
  });
  for (const reloaded of [false, true]) {
    using first = createFrame({ width: 40, height: 6 }, undefined, { folder: "/w", sessionId: "s1" });
    const before = fakeSessions();
    let chat = await loadChat(first, before);
    first.start();
    await waitForSettled();
    first.clipboard = PNG;
    first.paste("see ");
    first.key("ctrl+v");
    await waitForSettled();
    first.paste("x".repeat(301));
    using second = createFrame({ width: 40, height: 6 }, undefined, { folder: "/w" });
    let frame = first;
    let sessions = before;
    if (reloaded) {
      frame = second;
      sessions = fakeSessions();
      chat = await loadChat(second, sessions);
      sessions.state.openFails = 1;
      second.start(first.snapshot());
      await waitForSettled();
      chat.notices.length = 0;
    }
    // The store has no row of the session, so it is gone after its close.
    sessions.close("s1");
    sessions.state.openFails = 1;
    frame.key("enter");
    await waitForSettled();
    const refused = [[...sessions.inputs], draft(composerOf(chat).state), [...chat.notices]];
    frame.key("enter");
    await waitForSettled();

    assertEquals(refused, [
      [],
      [`see ${"x".repeat(301)}`, [[4, 305, "[Pasted text · 301 chars]"]]],
      [
        "error yuke could not send the message: Error: the session with the images of the draft is gone. The text stays: attach the images again, or send it without them",
      ],
    ]);
    assertEquals(
      [chat.chat.sessionId(), sessions.inputs],
      ["s-new", [[{ kind: "userText", text: `see ${"x".repeat(301)}` }]]],
    );
  }
});

test("the unsaved text is the whole draft with a label for each image, and an empty draft gives none", async () => {
  using ready = await openChat({ width: 40, height: 6 });
  const { frame } = ready;
  await waitForSettled();
  const empty = frame.unsavedText();
  frame.paste(" \n");
  const blank = frame.unsavedText();
  frame.clipboard = PNG;
  frame.paste("see ");
  frame.key("ctrl+v");
  await waitForSettled();
  frame.key("ctrl+v");
  await waitForSettled();
  frame.paste("x".repeat(301));
  assertEquals(
    [empty, blank, frame.unsavedText()],
    [undefined, undefined, ` \nsee [image 1][image 2]${"x".repeat(301)}`],
  );
});
