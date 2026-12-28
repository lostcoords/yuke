// The `input.before` hook: its event, its chain, and each answer.

import { writeFile } from "yuke:fs";
import type { InputBeforeAnswer, PluginSession } from "yuke:plugins";
import { assertEquals, createHost, folder, test } from "yuke:test";

const typed = (text: string) =>
  ({ source: { kind: "user" }, kind: "message", blocks: [{ kind: "userText", text: text }] }) as const;

/** A plugin whose `input.before` handler gives `answer`. */
const answering =
  (answer: InputBeforeAnswer | undefined): PluginSession =>
  (s) => {
    s.addHook("input.before", () => answer);
  };

test("an input without an answer stays as it is", async () => {
  await using host = await createHost({ plugins: [{ name: "quiet", server: { session: answering(undefined) } }] });
  const session = await host.openSession();

  assertEquals(await session.runHook("input.before", typed("hi")), "keep");
});

test("a replace feeds the next handler, and the decision holds the last blocks", async () => {
  const seen: unknown[] = [];
  const first: PluginSession = (s) => {
    s.addHook("input.before", (event) => {
      seen.push(JSON.stringify({ source: event.source, kind: event.kind, blocks: event.blocks }));
      return { replace: { blocks: [{ kind: "userText", text: "expanded" }] } };
    });
  };
  const second: PluginSession = (s) => {
    s.addHook("input.before", (event) => {
      seen.push(JSON.stringify(event.blocks));
      return undefined;
    });
  };
  await using host = await createHost({
    plugins: [
      { name: "first", server: { session: first } },
      { name: "second", server: { session: second } },
    ],
  });
  const session = await host.openSession();

  const decision = await session.runHook("input.before", typed("/skill:pdf"));

  assertEquals(decision, { replace: { blocks: [{ kind: "userText", text: "expanded" }] } });
  assertEquals(seen, [
    '{"source":{"kind":"user"},"kind":"message","blocks":[{"kind":"userText","text":"/skill:pdf"}]}',
    '[{"kind":"userText","text":"expanded"}]',
  ]);
});

test("a denial removes the input with a notice, and the later handlers do not run", async () => {
  let later = false;
  const guard = answering({ deny: "it names a secret" });
  const after: PluginSession = (s) => {
    s.addHook("input.before", () => {
      later = true;
      return undefined;
    });
  };
  await using host = await createHost({
    plugins: [
      { name: "guard", server: { session: guard } },
      { name: "later", server: { session: after } },
    ],
  });
  const session = await host.openSession();

  const decision = await session.runHook("input.before", typed("my key is 123"));

  assertEquals(decision, "remove");
  assertEquals(
    host.notices.map((notice) => [notice.source, notice.level, notice.text]),
    [["guard", "warn", "The plugin denied the input: it names a secret"]],
  );
  assertEquals(later, false);
});

test("handled removes the input with no notice", async () => {
  await using host = await createHost({
    plugins: [{ name: "commands", server: { session: answering({ handled: true }) } }],
  });
  const session = await host.openSession();

  assertEquals(await session.runHook("input.before", typed("/compact")), "remove");
  assertEquals(host.notices, []);
});

test("a throw removes the input, and an error notice names the plugin", async () => {
  const check: PluginSession = (s) => {
    s.addHook("input.before", () => {
      throw new Error("boom");
    });
  };
  await using host = await createHost({ plugins: [{ name: "check", server: { session: check } }] });
  const session = await host.openSession();

  const decision = await session.runHook("input.before", typed("hi"));

  assertEquals(
    [decision, host.notices.map((notice) => [notice.source, notice.level, notice.text])],
    ["remove", [["host:plugins", "error", "input.before of plugin check failed: Error: boom"]]],
  );
});

test("a replace keeps blocks in order and stores media from bytes and a path", async () => {
  let size = 0;
  const media: PluginSession = (s) => {
    s.addHook("input.before", (event) => {
      const added = { mimeType: "image/png", bytes: new Uint8Array([1, 2, 3]) };
      return {
        replace: {
          blocks: [
            ...event.blocks,
            added,
            { kind: "userText", text: "look" },
            { mimeType: "image/png", path: "added.png" },
          ],
        },
      } as InputBeforeAnswer;
    });
    s.addHook("input.before", (event) => {
      const added = event.blocks[1];
      size = added !== undefined && "bytes" in added && added.bytes !== undefined ? added.bytes.length : -1;
      return undefined;
    });
  };
  await using host = await createHost({ plugins: [{ name: "media", server: { session: media } }] });
  const session = await host.openSession();
  await writeFile(`${folder()}/added.png`, new Uint8Array([4, 5]));

  const decision = await session.runHook("input.before", {
    source: { kind: "user" },
    kind: "message",
    blocks: [{ mimeType: "image/jpeg", bytes: new Uint8Array([9, 9, 9, 9]) }],
  });

  const blocks = typeof decision === "object" ? decision.replace.blocks : [];
  assertEquals(
    blocks.map((block) => ("bytes" in block ? [block.mimeType, [...block.bytes]] : block)),
    [["image/jpeg", [9, 9, 9, 9]], ["image/png", [1, 2, 3]], { kind: "userText", text: "look" }, ["image/png", [4, 5]]],
  );
  assertEquals(size, 3);
});

test("the event gives the blocks in order, and a media block can name a file", async () => {
  const kinds: string[] = [];
  const look: PluginSession = (s) => {
    s.addHook("input.before", (event) => {
      kinds.push(...event.blocks.map((block) => ("kind" in block ? block.kind : "file")));
      return undefined;
    });
  };
  await using host = await createHost({ plugins: [{ name: "look", server: { session: look } }] });
  const session = await host.openSession();
  await writeFile(`${folder()}/c.png`, new Uint8Array([2, 3]));

  const decision = await session.runHook("input.before", {
    source: { kind: "user" },
    kind: "message",
    blocks: [
      { mimeType: "image/png", bytes: new Uint8Array([1]) },
      { kind: "userText", text: "look" },
      { mimeType: "image/png", path: "c.png" },
    ],
  });

  assertEquals([decision, kinds], ["keep", ["media", "userText", "media"]]);
});

test("a notification shows its plugin source and its kind", async () => {
  const seen: string[] = [];
  const watch: PluginSession = (s) => {
    s.addHook("input.before", (event) => {
      seen.push(`${event.source.kind} ${"name" in event.source ? event.source.name : ""} ${event.kind}`);
      return undefined;
    });
  };
  await using host = await createHost({ plugins: [{ name: "watch", server: { session: watch } }] });
  const session = await host.openSession();

  await session.runHook("input.before", {
    source: { kind: "plugin", name: "host:jobs" },
    kind: "notification",
    blocks: [{ kind: "userText", text: "the job ended" }],
  });

  assertEquals(seen, ["plugin host:jobs notification"]);
});
