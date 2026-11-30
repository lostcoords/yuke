// The paste of a large image into the composer: the session stores and sends the scaled image.

import { assertEquals, createFrame, test, waitForSettled } from "yuke:test";
import { TextEditor } from "yuke:tui";
import { fakeSessions, loadChat, SETTINGS } from "./chat.ts";
import { grayPng } from "./png.ts";

/** Paste the PNG `bytes` with ctrl+v into a chat, send it, and give the stored bytes and the inputs that the session got. */
async function pasteAndSend(bytes: Uint8Array) {
  using frame = createFrame({ width: 40, height: 6 }, undefined, { folder: "/w", sessionId: "s1" });
  const sessions = fakeSessions();
  const chat = await loadChat(frame, sessions);
  frame.start();
  await waitForSettled();
  frame.clipboard = { bytes, mimeType: "image/png" };
  frame.key("ctrl+v");
  await waitForSettled();
  const composer = chat.tui.widgets.list().find((mount) => mount.widget instanceof TextEditor)?.widget as TextEditor;
  const shown = composer.state.spans.map((span) => span.label);
  frame.key("enter");
  await waitForSettled();
  return { shown, stored: Uint8Array.from(sessions.blobs[0] ?? []), inputs: sessions.inputs, notices: chat.notices };
}

test("ctrl+v stores a PNG above 2000 pixels scaled down and sends the scaled image", async () => {
  const result = await pasteAndSend(grayPng(4000, 2, new Uint8Array(8000).fill(7)));
  const header = new DataView(result.stored.buffer);
  assertEquals(
    [result.shown, [header.getUint32(16), header.getUint32(20)], result.inputs, result.notices],
    [
      ["[image 1]"],
      [2000, 1],
      [[{ kind: "media", blob: { digest: "d1", len: result.stored.length }, mimeType: "image/png" }]],
      [],
    ],
  );
});

test("an image of a message shows under its label once its blob loads", async () => {
  const png = grayPng(8, 4, new Uint8Array(32).fill(7));
  const media = { kind: "media", blob: { digest: "d1", len: png.length }, mimeType: "image/png" } as const;
  const sessions = fakeSessions([
    { seq: 1, kind: "settings", ...SETTINGS },
    {
      seq: 2,
      kind: "commit",
      commit: { blocks: [{ kind: "userText", text: "look " }, media] },
      consumed: [{ id: 1, source: { kind: "user" }, kind: "message", blockCount: 2 }],
    },
  ]);
  // The digest d1 names the first blob of the fake.
  sessions.blobs.push([...png]);
  using frame = createFrame({ width: 20, height: 14 }, undefined, { folder: "/w", sessionId: "s1" });
  await loadChat(frame, sessions);
  frame.start();
  await waitForSettled();
  // The first frame with the handle of the session asks for the image, and a frame after its load shows it.
  frame.draw();
  await waitForSettled();
  frame.draw();
  // 18 columns of an image of 8 × 4 pixels, with cells twice as high as wide, take 5 rows under the label.
  const rows = frame.rows();
  const images = rows.filter((row) => row.includes("\u{10eeee}"));
  assertEquals(
    [
      rows.some((row) => row.includes("look [image 1]")),
      images.length,
      images[0]?.trim().startsWith("\u{10eeee}\u{0305}\u{0305}"),
    ],
    [true, 5, true],
  );
});
