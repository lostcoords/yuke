// The `tool.after` hook: its chain, its answers, its media, and its failures.

import { writeFile, writeTextFile } from "yuke:fs";
import type { PluginSession } from "yuke:plugins";
import { assertEquals, createHost, folder, reply, type TestMedia, type TestToolResult, test } from "yuke:test";

const call = { callId: "c1", name: "read", arguments: { path: "notes.md" } };
const png = new Uint8Array([1, 2, 3]);
const jpeg = new Uint8Array([1, 2, 3, 4, 5]);

/** The result of `call`: a text, a png of 3 bytes, and a jpeg of 5 bytes. */
const original = {
  text: "secret: hunter2",
  isError: false,
  media: [
    { mimeType: "image/png", bytes: png },
    { mimeType: "image/jpeg", bytes: jpeg },
  ],
};

/** The plain values of `media`, for a comparison. */
function plain(media: readonly TestMedia[]): unknown[] {
  return media.map((item) => [item.mimeType, [...item.bytes]]);
}

/** The outcome of `run` with plain media. */
function outcome(result: TestToolResult): unknown {
  return { text: result.text, isError: result.isError, media: plain(result.media) };
}

/** The `tool.after` outcome for `original` with the plugins `plugins`. */
async function after(plugins: readonly { name: string; server: { session: PluginSession } }[]): Promise<unknown> {
  await using host = await createHost({ plugins });
  const session = await host.openSession();
  return outcome(await session.runHook("tool.after", { call, result: original }));
}

/** The error outcome with `text`, as the host gives it for a failed handler. */
function failed(text: string): unknown {
  return { text, isError: true, media: [] };
}

test("the result stays when no handler answers", async () => {
  const quiet: PluginSession = (s) => {
    s.addHook("tool.after", () => undefined);
  };

  assertEquals(await after([{ name: "quiet", server: { session: quiet } }]), {
    text: original.text,
    isError: false,
    media: [
      ["image/png", [...png]],
      ["image/jpeg", [...jpeg]],
    ],
  });
});

// An answer replaces only its own fields, so the media of the result stay.
test("each handler gets the call and the result after the answers before it", async () => {
  const redact: PluginSession = (s) => {
    s.addHook("tool.after", (event) => {
      const path = (event.call.arguments as { path: string }).path;
      return {
        text: `${event.call.callId} ${event.call.name} ${path}: ${event.result.text.replace("hunter2", "***")}`,
      };
    });
  };
  const flag: PluginSession = (s) => {
    s.addHook("tool.after", (event) => ({ text: `${event.result.text} (${event.result.isError})`, isError: true }));
  };

  assertEquals(
    await after([
      { name: "redact", server: { session: redact } },
      { name: "flag", server: { session: flag } },
    ]),
    {
      text: "c1 read notes.md: secret: *** (false)",
      isError: true,
      media: [
        ["image/png", [...png]],
        ["image/jpeg", [...jpeg]],
      ],
    },
  );
});

// The id of a result item names that item. The item, a copy of the item, and its id alone each keep the item.
test("an answer keeps, reorders, removes, and adds media", async () => {
  const pics: PluginSession = (s) => {
    s.addHook("tool.after", (event) => {
      const [first, second] = event.result.media;
      if (first === undefined || second === undefined || !("id" in first) || !("id" in second)) return undefined;
      return {
        text: event.result.media
          .map((item) => ("id" in item ? `${item.id} ${item.mimeType} ${item.size}` : ""))
          .join(", "),
        media: [
          second,
          { ...first },
          { id: second.id },
          { mimeType: "image/gif", bytes: new Uint8Array([1, 2]) },
          { mimeType: "text/plain", path: "pics.txt" },
        ],
      };
    });
  };
  await writeTextFile(`${folder()}/pics.txt`, "a picture");

  assertEquals(await after([{ name: "pics", server: { session: pics } }]), {
    text: "0 image/png 3, 1 image/jpeg 5",
    isError: false,
    media: [
      ["image/jpeg", [...jpeg]],
      ["image/png", [...png]],
      ["image/jpeg", [...jpeg]],
      ["image/gif", [1, 2]],
      ["text/plain", [...new TextEncoder().encode("a picture")]],
    ],
  });
});

// Two items can hold the same bytes, so each item has its own id.
test("an answer keeps the second of two items with the same bytes", async () => {
  const pick: PluginSession = (s) => {
    s.addHook("tool.after", (event) => {
      const second = event.result.media[1];
      return second !== undefined && "id" in second ? { media: [{ id: second.id }] } : undefined;
    });
  };
  await using host = await createHost({ plugins: [{ name: "pick", server: { session: pick } }] });
  const session = await host.openSession();

  const result = await session.runHook("tool.after", {
    call,
    result: {
      ...original,
      media: [
        { mimeType: "image/png", bytes: png },
        { mimeType: "image/webp", bytes: png },
      ],
    },
  });

  assertEquals(plain(result.media), [["image/webp", [...png]]]);
});

test("a media item of the event can name a file, and the handler sees the size of each item", async () => {
  const sizes: unknown[] = [];
  const measure: PluginSession = (s) => {
    s.addHook("tool.after", (event) => {
      sizes.push(...event.result.media.map((item) => ("id" in item ? [item.mimeType, item.size] : item)));
      return undefined;
    });
  };
  await using host = await createHost({ plugins: [{ name: "measure", server: { session: measure } }] });
  const session = await host.openSession();
  await writeFile(`${folder()}/b.png`, new Uint8Array([4, 5]));

  const result = await session.runHook("tool.after", {
    call,
    result: {
      ...original,
      media: [
        { mimeType: "image/png", bytes: png },
        { mimeType: "image/png", path: "b.png" },
      ],
    },
  });

  assertEquals(sizes, [
    ["image/png", 3],
    ["image/png", 2],
  ]);
  assertEquals(plain(result.media), [
    ["image/png", [...png]],
    ["image/png", [4, 5]],
  ]);
});

// The handlers of a run are fixed at its start, also for the plugins after the one that changes them.
test("a change of the handlers during a run changes only the next run", async () => {
  let swap = (): void => {};
  const first: PluginSession = (s) => {
    s.addHook("tool.after", () => {
      swap();
      return undefined;
    });
  };
  const second: PluginSession = (s) => {
    let remove = s.addHook("tool.after", (event) => ({ text: `${event.result.text} old` }));
    swap = () => {
      remove();
      remove = s.addHook("tool.after", (event) => ({ text: `${event.result.text} new` }));
    };
  };
  await using host = await createHost({
    plugins: [
      { name: "first", server: { session: first } },
      { name: "second", server: { session: second } },
    ],
  });
  const session = await host.openSession();

  const runs = [
    await session.runHook("tool.after", { call, result: original }),
    await session.runHook("tool.after", { call, result: original }),
  ];

  assertEquals(
    runs.map((result) => result.text),
    ["secret: hunter2 old", "secret: hunter2 new"],
  );
});

// The engine asks for the calls of a parallel group together, so the runs of two calls overlap.
test("each of two overlapping calls gets its own answer", async () => {
  const first = Promise.withResolvers<void>();
  const slow: PluginSession = (s) => {
    s.tools.add({
      name: "echo",
      description: "Echo the text.",
      concurrency: "parallel",
      inputSchema: { type: "object", properties: { text: { type: "string" } }, required: ["text"] },
      execute: (args) => args.text,
    });
    s.addHook("tool.after", async (event) => {
      if (event.result.text === "first") await first.promise;
      else first.resolve();
      return { text: `${event.call.callId}: ${event.result.text}` };
    });
  };
  const calls = ["first", "second"].map((text) => ({ name: "echo", args: { text } }));
  const replies = [reply.toolCalls(calls), reply.text("Done.")];
  await using host = await createHost({ plugins: [{ name: "slow", server: { session: slow } }], replies });
  const session = await host.openSession();

  await session.sendMessage("Echo.");

  const results = session.transcript.entries.flatMap((entry) => (entry.kind === "tool" ? [entry.result] : []));
  assertEquals(
    results.map((result) => result?.content),
    ["first", "second"].map((text, index) => `${results[index]?.callId}: ${text}`),
  );
});

test("a throw gives an error result that names the plugin", async () => {
  const check: PluginSession = (s) => {
    s.addHook("tool.after", () => {
      throw new Error("no redaction today");
    });
  };

  assertEquals(
    await after([{ name: "check", server: { session: check } }]),
    failed("tool.after of plugin check failed: Error: no redaction today"),
  );
});

test("a new media item that cannot be read gives an error result", async () => {
  const pics: PluginSession = (s) => {
    s.addHook("tool.after", () => ({ media: [{ mimeType: "image/png", path: "missing.png" }] }));
  };

  const result = (await after([{ name: "pics", server: { session: pics } }])) as {
    text: string;
    isError: boolean;
    media: unknown[];
  };

  assertEquals(
    [result.text.startsWith("the tool.after hooks failed: missing.png: "), result.isError, result.media],
    [true, true, []],
  );
});

const diff = { kind: "diff", path: "notes.md", patch: "@@ -1 +1 @@\n-secret: hunter2\n+secret: hunter3\n" } as const;

// The display is what a chat shows in place of the text, so a redaction that keeps the display would still show it.
for (const [name, answer, expected] of [
  ["leaves out display, so the display stays", { text: "secret: ***" }, [diff]],
  ["answers [], so the display goes", { text: "secret: ***", display: [] }, []],
  [
    "answers a list, so the list replaces the display",
    { text: "secret: ***", display: [{ kind: "markdown", text: "secret: ***" }] },
    [{ kind: "markdown", text: "secret: ***" }],
  ],
] as const) {
  test(`a handler that ${name}`, async () => {
    const redact: PluginSession = (s) => {
      s.addHook("tool.after", () => answer);
    };
    await using host = await createHost({ plugins: [{ name: "redact", server: { session: redact } }] });
    const session = await host.openSession();

    const result = await session.runHook("tool.after", { call, result: { ...original, display: [diff] } });

    assertEquals(result.display, expected);
  });
}
