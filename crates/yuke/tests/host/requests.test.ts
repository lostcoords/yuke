// The requests of the plugins to the client in a session of the test host.

import { ClientRequestError, type PluginSession, type RequestHandler } from "yuke:plugins";
import type { ExtensionRequestParams } from "yuke:protocol";
import { assertEquals, assertRejects, createFrame, createHost, test, waitForSettled } from "yuke:test";

/** A plugin whose tool `read_session` sends a request. It gives the result, the error, or an event of a failure. */
const requester: PluginSession = (s) => {
  s.tools.add({
    name: "read_session",
    description: "Read a session.",
    concurrency: "serial",
    inputSchema: { type: "object", properties: {} },
    execute: async (_args, context) => {
      try {
        const found = (await s.sendClientRequest("session.read", { id: "S-42" }, { signal: context.signal })) as {
          title: string;
        };
        return `title: ${found.title}`;
      } catch (error) {
        if (error instanceof ClientRequestError) return `refused ${error.code} ${error.message} ${error.data}`;
        s.sendClientEvent("failed", String(error));
        throw error;
      }
    },
  });
};

test("without a client, a request rejects at once with an Error", async () => {
  await using host = await createHost({ plugins: [{ name: "requester", server: { session: requester } }] });
  const session = await host.openSession();

  const outcome = await session.call("read_session", {});

  assertEquals(
    host.events.map((event) => event.data),
    ["Error: no client can answer the request"],
  );
  assertEquals(outcome.isError, true);
});

test("the result of onClientRequest reaches the plugin, and onClientRequest gets the request", async () => {
  const requests: ExtensionRequestParams[] = [];
  await using host = await createHost({
    plugins: [{ name: "requester", server: { session: requester } }],
    onClientRequest: (request) => {
      requests.push(request);
      return { title: "fix the login" };
    },
  });
  const session = await host.openSession();

  assertEquals((await session.call("read_session", {})).text, "title: fix the login");
  assertEquals(requests, [
    { sessionId: session.id, extension: "requester", request: "session.read", data: { id: "S-42" } },
  ]);
});

test("a thrown ClientRequestError of onClientRequest is the error answer", async () => {
  await using host = await createHost({
    plugins: [{ name: "requester", server: { session: requester } }],
    onClientRequest: async () => {
      throw new ClientRequestError("no such session", { code: -32_001, data: "deleted" });
    },
  });
  const session = await host.openSession();

  assertEquals((await session.call("read_session", {})).text, "refused -32001 no such session deleted");
});

test("a cancel of the plugin ends its wait while onClientRequest still runs", async () => {
  let responding = false;
  await using host = await createHost({
    plugins: [{ name: "requester", server: { session: requester } }],
    onClientRequest: () => {
      responding = true;
      return new Promise(() => undefined);
    },
  });
  const session = await host.openSession();
  const stop = new AbortController();

  const called = session.call("read_session", {}, { signal: stop.signal });
  await waitForSettled();
  assertEquals(responding, true);
  stop.abort(new Error("stop"));

  await assertRejects(() => called);
  assertEquals(
    host.events.map((event) => String(event.data).split(":")[0]),
    ["AbortError"],
  );
});

test("the remover of a request handler brings the earlier one back, also when both are one function", async () => {
  const answers: unknown[] = [];
  using frame = createFrame({ width: 20, height: 4 });
  const same: RequestHandler = () => "same";
  await using host = await createHost({
    frame,
    plugins: [
      {
        name: "p",
        server: {
          apply: (ctx) => {
            ctx.setRequestHandler("twice", () => "first");
            ctx.setRequestHandler("twice", () => "second")();
            const remove = ctx.setRequestHandler("same", same);
            ctx.setRequestHandler("same", same);
            remove();
            ctx.setRequestHandler("none", () => "gone")();
          },
        },
        tui: {
          apply: async (ctx) => {
            for (const name of ["twice", "same", "none"]) {
              answers.push(await ctx.server.request(name).catch(() => "no handler"));
            }
          },
        },
      },
    ],
  });
  await waitForSettled();

  assertEquals([answers, host.notices], [["first", "same", "no handler"], []]);
});
