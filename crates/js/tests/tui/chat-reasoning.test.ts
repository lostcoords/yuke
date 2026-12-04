// Shared reasoning runs in the bundled chat: one fold and source for adjacent provider blocks.

import { assert, assertEquals, createFrame, test, waitForSettled } from "yuke:test";
import { commit, fakeSessions, loadChat, openChat, SETTINGS, transcriptRows } from "./chat.ts";

test("one thought opens and copies every adjacent reasoning block of a saved response", async () => {
  using frame = createFrame({ width: 60, height: 14 }, undefined, { folder: "/w", sessionId: "s1" });
  const sessions = fakeSessions([
    { seq: 1, kind: "settings", ...SETTINGS },
    commit(2, [
      { kind: "reasoning", text: "first thought" },
      { kind: "reasoning", text: "second thought" },
    ]),
  ]);
  const chat = await loadChat(frame, sessions);
  frame.start();
  await waitForSettled();
  assertEquals(
    transcriptRows(frame).filter((row) => row !== ""),
    [" Thought"],
  );
  frame.click(2, 1);
  assertEquals(transcriptRows(frame).slice(0, 6), ["", " Thought", " first thought", "", " second thought", ""]);
  const view = chat.transcript();
  const thought = view.document.items.find((item) =>
    item.sections.some((section) => section.text === "first thought\n\nsecond thought"),
  );
  assert(thought !== undefined);
  const from = { item: thought.id, section: "text", offset: 0 };
  const to = { ...from, offset: "first thought\n\nsecond thought".length };
  assertEquals(view.text({ from, to }), "first thought\n\nsecond thought");
  const snapshot = frame.snapshot();
  using restored = createFrame({ width: 60, height: 14 });
  await loadChat(restored, sessions);
  restored.start(snapshot);
  await waitForSettled();
  assertEquals(transcriptRows(restored).slice(0, 6), ["", " Thought", " first thought", "", " second thought", ""]);
  frame.click(2, 4);
  assertEquals(
    transcriptRows(frame).filter((row) => row !== ""),
    [" Thought"],
  );
});

test("adjacent empty reasoning blocks keep one working phase without drawing thought rows", async () => {
  const sessions = fakeSessions([{ seq: 1, kind: "settings", ...SETTINGS }]);
  using ready = await openChat({ width: 60, height: 14 }, sessions);
  const { frame } = ready;
  await waitForSettled();
  sessions.push({ kind: "state", state: "running" });
  sessions.push({ kind: "draftStarted", draftId: "d" });
  sessions.push({
    kind: "model",
    draftId: "d",
    event: { kind: "blockStarted", blockId: 0, content: { kind: "reasoning" } },
  });
  sessions.push({
    kind: "model",
    draftId: "d",
    event: { kind: "blockStarted", blockId: 1, content: { kind: "reasoning" } },
  });
  sessions.push({ kind: "model", draftId: "d", event: { kind: "reasoningDelta", blockId: 1, text: " \n\t" } });
  frame.draw();
  assertEquals(
    transcriptRows(frame).filter((row) => row !== "" && !row.includes("to interrupt")),
    [],
  );
  assert(frame.find("Thinking…") !== undefined);
  sessions.push({ kind: "model", draftId: "d", event: { kind: "reasoningDelta", blockId: 0, text: "first" } });
  sessions.push({
    kind: "model",
    draftId: "d",
    event: { kind: "reasoningDelta", blockId: 1, text: "second" },
  });
  frame.draw();
  assertEquals(
    transcriptRows(frame).filter((row) => row !== "" && !row.includes("to interrupt")),
    [" Thinking"],
  );
  frame.click(2, 1);
  assertEquals(
    transcriptRows(frame).filter((row) => row !== "" && !row.includes("to interrupt")),
    // The tab of the second block takes four cells.
    [" Thinking", " first", "     second"],
  );
});

test("a saved thought shows how long the model thought, also without text", async () => {
  using frame = createFrame({ width: 60, height: 14 }, undefined, { folder: "/w", sessionId: "s1" });
  const sessions = fakeSessions([
    { seq: 1, kind: "settings", ...SETTINGS },
    commit(
      2,
      [
        { kind: "reasoning", text: "plan" },
        { kind: "assistantText", text: "Done." },
        { kind: "reasoning", text: "" },
      ],
      {
        display: {
          reasoning: [
            { blockIndex: 0, durationMs: 72_400 },
            { blockIndex: 2, durationMs: 3900 },
          ],
          calls: [],
          results: [],
        },
      },
    ),
  ]);
  await loadChat(frame, sessions);
  frame.start();
  await waitForSettled();

  assertEquals(
    transcriptRows(frame).filter((row) => row !== ""),
    [" Thought for 1m 12s", " Done.", " Thought for 3s"],
  );
});
