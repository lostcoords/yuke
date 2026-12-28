// The plugin loader: the context of `apply`, the exports, the services, the options, and the failures.

import { mkdir, stat, writeTextFile } from "yuke:fs";
import type { PluginServer, PluginSession, ServerApply, TuiApply } from "yuke:plugins";
import { assert, assertEquals, assertRejects, createFrame, createHost, folder, test, waitForSettled } from "yuke:test";

/** The lines of a rejected `createHost` that name a failed plugin, in load order. Other lines are stacks. */
async function failures(host: Promise<unknown>): Promise<string[]> {
  const error = await assertRejects(() => host);
  const message = error instanceof Error ? error.message : String(error);
  return message.split("\n").filter((line) => /^plugin /i.test(line));
}

/**
 * Write the manifest of the plugin `name` to a folder of the test. With `source`, the plugin gets a server part with that
 * code and the services of `fields`.
 */
async function writePlugin(name: string, fields: Record<string, unknown>, source?: string): Promise<string> {
  const root = `${folder()}/${name}`;
  await mkdir(root);
  const parts = source === undefined ? {} : { server: { entry: "index.ts", ...fields } };
  await writeTextFile("plugin.json", JSON.stringify({ name, extensions: { "sh.yuke": parts } }), {
    folder: root,
  });
  if (source !== undefined) await writeTextFile("index.ts", source, { folder: root });
  return root;
}

test("a folder plugin loads through its manifest, and its options pass its schema", async () => {
  const root = await writePlugin(
    "greeter",
    {},
    `export const optionsSchema = { type: "object", properties: { word: { type: "string" } } };
     export function apply(ctx) { ctx.notify("info", ctx.options.word); }`,
  );

  await using host = await createHost({ plugins: [{ folder: root, options: { word: "loaded" } }] });

  assertEquals(
    host.notices.map((notice) => notice.text),
    ["loaded"],
  );
});

declare module "yuke:plugins" {
  interface Services {
    "test.words.v1": { readonly word: string };
    "test.counts.v1": { readonly count: number };
  }
}

test("a given plugin uses a service from an earlier folder plugin", async () => {
  const root = await writePlugin(
    "words",
    { provides: ["test.words.v1"] },
    `export function apply(ctx) { ctx.provide("test.words.v1", { word: "shared" }); }`,
  );
  const reader: ServerApply = (ctx) => {
    ctx.notify("info", ctx.get("test.words.v1").word);
    return undefined;
  };

  await using host = await createHost({
    plugins: [{ folder: root }, { name: "reader", server: { apply: reader, uses: ["test.words.v1"] } }],
  });

  assertEquals(
    host.notices.map((notice) => [notice.source, notice.text]),
    [["reader", "shared"]],
  );
});

test("a list with a folder plugin and a given plugin of the same name rejects the host", async () => {
  const root = await writePlugin("twin", {}, "export function apply() {}");

  const error = await assertRejects(() => createHost({ plugins: [{ folder: root }, { name: "twin" }] }));

  assertEquals(error instanceof Error ? error.message : error, "plugin twin: another plugin of the list has this name");
});

test("a given plugin before its folder provider loads after it and gets the service in its apply", async () => {
  const root = await writePlugin(
    "words",
    { provides: ["test.words.v1"] },
    `export function apply(ctx) { ctx.provide("test.words.v1", { word: "later" }); }`,
  );
  const reader: ServerApply = (ctx) => {
    ctx.notify("info", ctx.get("test.words.v1").word);
    return undefined;
  };

  await using host = await createHost({
    plugins: [{ name: "reader", server: { apply: reader, uses: ["test.words.v1"] } }, { folder: root }],
  });

  assertEquals(
    host.notices.map((notice) => [notice.source, notice.text]),
    [["reader", "later"]],
  );
});

test("a folder plugin reads a file beside its module through import.meta", async () => {
  const root = await writePlugin(
    "prompted",
    {},
    `import { readTextFile } from "yuke:fs";
     export const session = (s) => {
       s.tools.add({
         name: "prompt",
         description: "Read the prompt.",
         concurrency: "serial",
         inputSchema: { type: "object", properties: {} },
         execute: () => readTextFile("prompt.md", { folder: import.meta.dirname }),
       });
     };`,
  );
  await writeTextFile("prompt.md", "Be brief.", { folder: root });
  await using host = await createHost({ plugins: [{ folder: root }] });
  const session = await host.openSession();

  assertEquals((await session.call("prompt", {})).text, "Be brief.");
});

test("apply runs once with its context, and session runs for each session", async () => {
  let applied = 0;
  let seen: unknown[] = [];
  let dataDir = "";
  const sessions: string[] = [];
  const apply: ServerApply = (ctx) => {
    applied += 1;
    const signal = ctx.signal;
    // A plugin cannot abort the signal of its context: it has no `abort`, and a dispatched event does not abort it.
    const aborts = ["abort" in signal, signal.dispatchEvent(new Event("abort")), signal.aborted];
    seen = [ctx.name, "root" in ctx, ctx.dataDir.endsWith("/data/plugins/one"), aborts, "tools" in ctx, "tui" in ctx];
    dataDir = ctx.dataDir;
    return undefined;
  };
  globalThis.applyOfOne = apply;
  globalThis.sessionOfOne = (s: Parameters<PluginSession>[0]) => {
    sessions.push(s.folder);
    s.tools.add({
      name: "hello",
      description: "Say hello.",
      concurrency: "serial",
      inputSchema: { type: "object", properties: {} },
      execute: () => "hello",
    });
  };
  const root = await writePlugin(
    "one",
    {},
    "export const apply = (ctx) => globalThis.applyOfOne(ctx); export const session = (s) => globalThis.sessionOfOne(s);",
  );
  await mkdir(`${folder()}/a`);
  await mkdir(`${folder()}/b`);
  await using host = await createHost({ plugins: [{ folder: root }] });

  const first = await host.openSession({ folder: `${folder()}/a` });
  const second = await host.openSession({ folder: `${folder()}/b` });

  assertEquals([(await first.call("hello", {})).text, (await second.call("hello", {})).text], ["hello", "hello"]);
  assertEquals(seen, ["one", false, true, [false, true, false], false, false]);
  assertEquals([applied, (await stat(dataDir)).isDirectory], [1, true]);
  assertEquals(sessions, [`${folder()}/a`, `${folder()}/b`]);
});

declare global {
  // The folder plugin of the first test reaches its code through these globals.
  var applyOfOne: ServerApply;
  var sessionOfOne: PluginSession;
}

test("the close aborts each signal, then awaits each cleanup newest first, once", async () => {
  const events: string[] = [];
  const cleanup = Promise.withResolvers<void>();
  const signals: AbortSignal[] = [];
  const one: ServerApply = (ctx) => {
    signals.push(ctx.signal);
    return async () => {
      await cleanup.promise;
      events.push("one");
    };
  };
  const two: ServerApply = async (ctx) => {
    signals.push(ctx.signal);
    return () => {
      events.push(`two ${signals.map((signal) => signal.aborted)}`);
    };
  };
  const three: ServerApply = (ctx) => {
    signals.push(ctx.signal);
    return () => {
      events.push("three");
      throw new Error("broken cleanup");
    };
  };
  const host = await createHost({
    plugins: [
      { name: "one", server: { apply: one } },
      { name: "two", server: { apply: two } },
      { name: "three", server: { apply: three } },
    ],
  });

  let closed = false;
  const closing = host.close().then(() => {
    closed = true;
  });
  await waitForSettled();
  assertEquals(closed, false);
  assertEquals(events, ["three", "two true,true,true"]);
  cleanup.resolve();
  await closing;
  await host.close();

  assertEquals(events, ["three", "two true,true,true", "one"]);
  assertEquals(
    host.notices.map((notice) => [notice.source, notice.level, notice.text.split("\n")[0]]),
    [["three", "error", "The cleanup of the plugin failed: Error: broken cleanup"]],
  );
  assertEquals(/\n\s+at /.test(host.notices[0]?.text ?? ""), true);
});

test("a service passes to a later plugin, and a failed provider stops its users before they run", async () => {
  let count = 0;
  let ran = false;
  const host = createHost({
    plugins: [
      {
        name: "notes",
        server: {
          provides: ["test.counts.v1"],
          apply: (ctx) => {
            ctx.provide("test.counts.v1", { count: 3 });
            return undefined;
          },
        },
      },
      {
        name: "reader",
        server: {
          uses: ["test.counts.v1"],
          apply: (ctx) => {
            count = ctx.get("test.counts.v1").count;
            return undefined;
          },
        },
      },
      {
        name: "broken",
        server: {
          provides: ["test.store.v1"],
          apply: () => {
            throw new Error("no store");
          },
        },
      },
      {
        name: "middle",
        server: {
          uses: ["test.store.v1"],
          provides: ["test.index.v1"],
          apply: () => {
            ran = true;
            return undefined;
          },
        },
      },
      {
        name: "last",
        server: {
          uses: ["test.index.v1"],
          apply: () => {
            ran = true;
            return undefined;
          },
        },
      },
    ],
  });

  assertEquals(await failures(host), [
    "Plugin broken did not load: Error: no store",
    "Plugin middle did not load: it uses 'test.store.v1', and plugin broken that provides it did not load",
    "Plugin last did not load: it uses 'test.index.v1', and plugin middle that provides it did not load",
  ]);
  assertEquals([count, ran], [3, false]);
});

test("a plugin whose provider comes after it does not run, nor do its users, and the others load", async () => {
  const ran: string[] = [];
  const run =
    (name: string): ServerApply =>
    () => {
      ran.push(name);
      return undefined;
    };
  const host = createHost({
    plugins: [
      { name: "first", server: { uses: ["test.b.v1"], provides: ["test.a.v1"], apply: run("first") } },
      { name: "plain", server: { apply: run("plain") } },
      { name: "second", server: { uses: ["test.a.v1"], provides: ["test.b.v1"], apply: run("second") } },
    ],
  });

  assertEquals(await failures(host), [
    "Plugin first did not load: it uses 'test.b.v1', and no plugin before it provides it",
    "Plugin second did not load: it uses 'test.a.v1', and plugin first that provides it did not load",
  ]);
  assertEquals(ran, ["plain"]);
});

test("a plugin that provides a service of yuke rejects the host", async () => {
  const error = await assertRejects(() =>
    createHost({ plugins: [{ name: "catalogs", server: { provides: ["catalog"] } }] }),
  );

  assertEquals(
    error instanceof Error ? error.message : error,
    "plugin catalogs: 'catalog' is a service of yuke, and no plugin provides it",
  );
});

test("a provide of a service that the manifest does not name fails the load of the plugin", async () => {
  const host = createHost({
    plugins: [
      {
        name: "words",
        server: {
          apply: (ctx) => {
            ctx.provide("test.words.v1", { word: "unnamed" });
            return undefined;
          },
        },
      },
    ],
  });

  assertEquals(await failures(host), [
    "Plugin words did not load: TypeError: plugin words provides 'test.words.v1', and its manifest does not name it in provides",
  ]);
});

test("sendClientEvent sends an event with the plugin as its extension and its data as JSON", async () => {
  const todo: ServerApply = (ctx) => {
    ctx.sendClientEvent("changed", { version: 1, items: ["milk"] });
    ctx.sendClientEvent("cleared");
    return undefined;
  };
  await using host = await createHost({ plugins: [{ name: "todo", server: { apply: todo } }] });

  assertEquals(host.events, [
    { extension: "todo", event: "changed", data: { version: 1, items: ["milk"] } },
    { extension: "todo", event: "cleared", data: null },
  ]);
});

/** The options schema of the test plugins: one required string and two optional fields. */
const notesSchema = {
  type: "object",
  properties: {
    folder: { type: "string" },
    depth: { type: "integer", minimum: 1 },
    tags: { type: "array", items: { type: "string" } },
  },
  required: ["folder"],
} as const;

test("the checked options reach apply and each session as one frozen object", async () => {
  let applied: unknown;
  const sessions: unknown[] = [];
  let plain: unknown;
  await using host = await createHost({
    plugins: [
      {
        name: "notes",
        server: {
          optionsSchema: notesSchema,
          apply: (ctx) => {
            applied = ctx.options;
            return undefined;
          },
          session: (s) => {
            sessions.push(s.options);
          },
        },
        options: { folder: "~/notes", depth: null, tags: ["a"] },
      },
      {
        name: "plain",
        server: {
          session: (s) => {
            plain = s.options;
          },
        },
      },
    ],
  });

  await host.openSession();
  await host.openSession();

  const tags = (applied as { tags: unknown }).tags;
  assertEquals(JSON.stringify(applied), '{"folder":"~/notes","tags":["a"]}');
  assertEquals(
    [
      sessions.length,
      sessions.every((options) => options === applied),
      Object.isFrozen(applied),
      Object.isFrozen(tags),
    ],
    [2, true, true, true],
  );
  assertEquals([JSON.stringify(plain), Object.isFrozen(plain)], ["{}", true]);
});

test("options that fail the check fail the load of that plugin before its apply", async () => {
  const applied: string[] = [];
  const checked = (name: string, options?: Record<string, unknown>) => ({
    name,
    ...(options === undefined ? {} : { options }),
    server: {
      optionsSchema: notesSchema,
      apply: () => {
        applied.push(name);
        return undefined;
      },
    },
  });
  const codeless = await writePlugin("codeless", {});
  const host = createHost({
    plugins: [
      checked("missing"),
      checked("wrong", { folder: "x", depth: 0 }),
      checked("extra", { folder: "x", colour: "red" }),
      { name: "unasked", options: { a: 1 }, server: { apply: () => undefined } },
      { folder: codeless, options: { a: 1 } },
      checked("good", { folder: "x" }),
    ],
  });

  const failure = (name: string, text: string) => `Plugin ${name} did not load: TypeError: ${text}`;
  assertEquals(await failures(host), [
    failure("missing", "the options of the plugin: Set folder to a string."),
    failure("wrong", "the options of the plugin: Set depth to an integer of at least 1."),
    failure("extra", "the options of the plugin: Remove colour. The fields are: folder, depth, tags."),
    failure("unasked", "the plugin gets options, and it exports no optionsSchema"),
    failure("codeless", "the plugin gets options, and it exports no optionsSchema"),
  ]);
  assertEquals(applied, ["good"]);
});

test("the two parts of a folder plugin talk through requests and the state of a session", async () => {
  const root = `${folder()}/counter`;
  await mkdir(root);
  const manifest = {
    name: "counter",
    extensions: { "sh.yuke": { server: "./server.ts", tui: { entry: "./tui.ts" } } },
  };
  await writeTextFile("plugin.json", JSON.stringify(manifest), { folder: root });
  await writeTextFile(
    "server.ts",
    `export function session(s) {
       let count = 0;
       s.setClientState({ count });
       s.setRequestHandler("add", (data) => { count += data.by; s.setClientState({ count }); return count; });
     }
     export function apply(ctx) {
       ctx.setRequestHandler("fail", () => { throw new Error("no luck"); });
     }`,
    { folder: root },
  );
  await writeTextFile("tui.ts", "export const apply = (ctx) => globalThis.counterUi(ctx);", { folder: root });
  let server: PluginServer | undefined;
  const heard: unknown[] = [];
  globalThis.counterUi = (ctx) => {
    server = ctx.server;
    ctx.server.addStateListener((sessionId, state) => heard.push([sessionId, state]));
    return undefined;
  };
  using frame = createFrame({ width: 20, height: 2 });
  await using host = await createHost({ frame, plugins: [{ folder: root }] });
  assert(server !== undefined);
  const session = await host.openSession();
  const first = server.state(session.id);

  const answer = await server.request("add", { by: 2 }, { sessionId: session.id });
  const second = server.state(session.id);
  const failed = await assertRejects(() => server?.request("fail") as Promise<unknown>);
  const unknown = await assertRejects(() => server?.request("add") as Promise<unknown>);
  await session.close();

  assertEquals([first, answer, second], [{ count: 0 }, 2, { count: 2 }]);
  assertEquals(heard, [
    [session.id, { count: 0 }],
    [session.id, { count: 2 }],
    [session.id, undefined],
  ]);
  assertEquals(server.state(session.id), undefined);
  assert(String(failed).includes("no luck"), String(failed));
  assert(String(unknown).includes("no plugin counter answers the request add"), String(unknown));
});

declare global {
  // The terminal part of the folder plugin reaches its code through this global.
  var counterUi: TuiApply;
}

test("an abort of a request to the server part aborts the signal of its handler", async () => {
  let server: PluginServer | undefined;
  const aborted = Promise.withResolvers<string>();
  using frame = createFrame({ width: 20, height: 2 });
  await using _host = await createHost({
    frame,
    plugins: [
      {
        name: "waiter",
        server: {
          apply: (ctx) => {
            ctx.setRequestHandler("wait", (_data, context) => {
              const waited = Promise.withResolvers<never>();
              context.signal.addEventListener("abort", () => {
                aborted.resolve((context.signal.reason as Error).name);
                waited.reject(context.signal.reason);
              });
              return waited.promise;
            });
            return undefined;
          },
        },
        tui: {
          apply: (ctx) => {
            server = ctx.server;
            return undefined;
          },
        },
      },
    ],
  });
  const stop = new AbortController();

  const request = server?.request("wait", undefined, { signal: stop.signal }) as Promise<unknown>;
  await waitForSettled();
  stop.abort(new Error("the panel closed"));
  const reason = await assertRejects(() => request);

  assertEquals([String(reason), await aborted.promise], ["Error: the panel closed", "AbortError"]);
});

test("a failed server part leaves out the terminal part, and one line names the plugin", async () => {
  const ran: string[] = [];
  using frame = createFrame({ width: 20, height: 2 });

  const lines = await failures(
    createHost({
      frame,
      plugins: [
        {
          name: "broken",
          server: {
            apply: () => {
              throw new Error("no luck");
            },
          },
          tui: {
            provides: ["test.words.v1"],
            apply: () => {
              ran.push("broken");
              return undefined;
            },
          },
        },
        {
          name: "reader",
          tui: {
            uses: ["test.words.v1"],
            apply: () => {
              ran.push("reader");
              return undefined;
            },
          },
        },
      ],
    }),
  );

  assertEquals(ran, []);
  assertEquals(lines.length, 2, lines.join("\n"));
  assert(lines[0]?.includes("broken") && lines[0].includes("no luck"), lines[0]);
  assert(lines[1]?.includes("plugin broken that provides it did not load"), lines[1]);
});

test("a terminal part gets no service of a server part, and both parts get the options that they take", async () => {
  const seen: unknown[] = [];
  const optionsSchema = { type: "object", properties: { word: { type: "string" } } } as const;
  using frame = createFrame({ width: 20, height: 2 });
  await using _host = await createHost({
    frame,
    plugins: [
      {
        name: "words",
        options: { word: "shared" },
        server: {
          provides: ["test.words.v1"],
          optionsSchema,
          apply: (ctx) => {
            seen.push(ctx.options);
            ctx.provide("test.words.v1", { word: ctx.options.word });
            return undefined;
          },
        },
        tui: {
          apply: (ctx) => {
            seen.push(ctx.options, ctx.get("test.words.v1"));
            return undefined;
          },
        },
      },
    ],
  });

  // The terminal part exports no schema, so it gets no options.
  assertEquals(seen, [{ word: "shared" }, {}, undefined]);
});

test("the parts of a folder share no module, as in yuke", async () => {
  const root = `${folder()}/halves`;
  await mkdir(root);
  const write = (name: string, text: string) => writeTextFile(name, text, { folder: root });
  await write(
    "plugin.json",
    JSON.stringify({ name: "halves", extensions: { "sh.yuke": { server: "s.ts", tui: "t.ts" } } }),
  );
  await write("shared.ts", "export const seen: string[] = [];");
  await write("s.ts", 'import { seen } from "./shared.ts"; export function apply() { seen.push("server"); }');
  await write(
    "t.ts",
    `import { seen } from "./shared.ts";
     export function apply(ctx) { seen.push("tui"); ctx.notify("info", seen.join() + " " + import.meta.filename.endsWith("/t.ts")); }`,
  );
  using frame = createFrame({ width: 20, height: 2 });

  await using host = await createHost({ frame, plugins: [{ folder: root }] });

  assertEquals(
    host.notices.map((notice) => notice.text),
    ["tui true"],
  );
});
