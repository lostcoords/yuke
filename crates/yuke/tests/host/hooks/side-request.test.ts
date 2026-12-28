// `sideRequest` of a round event: the request of the round, with the context that the handler sees.

import type { PluginSession } from "yuke:plugins";
import type { Block, RequestSettings } from "yuke:protocol";
import {
  assertEquals,
  assertRejects,
  createHost,
  type ModelRequest,
  type Reply,
  reply,
  test,
  waitForSettled,
} from "yuke:test";

/** The context of the round: an input, an answer, and a second input. */
const context: Block[] = [
  { kind: "userText", text: "one" },
  { kind: "assistantText", text: "two" },
  { kind: "userText", text: "three" },
];

const settings: RequestSettings = {
  reasoning: {},
  temperature: 0.5,
  toolChoice: "auto",
};

const echo = { name: "echo", description: "Echo the text.", inputSchema: '{"type":"object"}', deferLoading: false };

/**
 * Run the `round.before` hooks of `plugins` for a round of `context`. The fake model answers the side requests with
 * `replies`. Return the requests that it got.
 */
async function round(
  plugins: readonly { name: string; server: { session: PluginSession } }[],
  replies: readonly Reply[],
): Promise<readonly ModelRequest[]> {
  await using host = await createHost({ plugins, replies });
  const session = await host.openSession();
  await session.runHook("round.before", {
    blocks: context,
    contextWindow: 1000,
    system: "Be brief.",
    tools: [echo],
    settings,
  });
  return host.requests;
}

/** The only request of `requests`. */
function only(requests: readonly ModelRequest[]): ModelRequest {
  assertEquals(requests.length, 1);
  return requests[0] as ModelRequest;
}

test("a side request repeats the round with the context that the handler sees, then the prompt", async () => {
  let answer: unknown;
  const first: PluginSession = (s) => {
    s.addHook("round.before", () => ({ replace: { head: [{ kind: "userText", text: "summary" }], keep: 1 } }));
  };
  const second: PluginSession = (s) => {
    s.addHook("round.before", async (event) => {
      const answered = await event.sideRequest({ prompt: "Summarize.", maxOutputTokens: 100 });
      answer = [answered.text, answered.finishReason, answered.usage.input, Object.isFrozen(answered)];
      return undefined;
    });
  };
  const replies = [reply.text("A summary.", { inputTokens: 900 })];

  const requests = await round(
    [
      { name: "first", server: { session: first } },
      { name: "second", server: { session: second } },
    ],
    replies,
  );

  assertEquals(answer, ["A summary.", "stop", 900, true]);
  const request = only(requests);
  const body = request.body as { temperature: number; max_tokens: number };
  assertEquals([request.system, request.tools, body.temperature, body.max_tokens], ["Be brief.", ["echo"], 0.5, 100]);
  assertEquals(request.messages, [{ role: "user", text: "summary\nthree\nSummarize." }]);
});

test("the blockCount option sends only the oldest blocks of the context", async () => {
  const compact: PluginSession = (s) => {
    s.addHook("round.before", async (event) => {
      await event.sideRequest({ prompt: "Summarize.", blockCount: 2 });
      return undefined;
    });
  };
  const replies = [reply.text("A summary.")];

  const requests = await round([{ name: "compact", server: { session: compact } }], replies);

  assertEquals(
    only(requests).messages.map((message) => [message.role, message.text]),
    [
      ["user", "one"],
      ["assistant", "two"],
      ["user", "Summarize."],
    ],
  );
});

test("an abort stops the request and rejects with the reason of the signal", async () => {
  let rejected = "";
  const controller = new AbortController();
  const compact: PluginSession = (s) => {
    s.addHook("round.before", async (event) => {
      const request = event.sideRequest({ prompt: "Summarize.", signal: controller.signal });
      try {
        await request;
      } catch (error) {
        rejected = error instanceof Error ? error.message : String(error);
      }
      return undefined;
    });
  };
  await using host = await createHost({
    plugins: [{ name: "compact", server: { session: compact } }],
    replies: [reply.stall("Half")],
  });
  const session = await host.openSession();
  const pending = session.runHook("round.before", {
    blocks: context,
    contextWindow: 1000,
    system: "Be brief.",
    tools: [echo],
    settings,
  });
  await waitForSettled();
  assertEquals(host.requests.length, 1);
  controller.abort(new Error("too slow"));
  await pending;

  assertEquals([rejected, host.requests.length], ["too slow", 1]);
});

test("a failed request rejects with its text", async () => {
  const compact: PluginSession = (s) => {
    s.addHook("round.before", async (event) => {
      await event.sideRequest({ prompt: "Summarize." });
      return undefined;
    });
  };
  const replies = [reply.failed("Half")];

  const error = await assertRejects(() => round([{ name: "compact", server: { session: compact } }], replies));

  const message = error instanceof Error ? error.message : String(error);
  assertEquals(message.startsWith("round.before of plugin compact failed: Error: "), true);
  assertEquals(message.includes("overloaded"), true);
});
