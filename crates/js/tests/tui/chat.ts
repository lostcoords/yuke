// The fixtures of the tests of the bundled chat: a fake session store, a chat in a frame, and the rows of a frame.

import type { ChatService } from "yuke:chat";
import { writeTextFile } from "yuke:fs";
import { apply } from "yuke:internal/bundled/chat";
import type { EventsPage, SessionHandle, SessionHandleEvent } from "yuke:plugins";
import type {
  Blob,
  Block,
  Commit,
  InteractionResponse,
  Job,
  ListCatalogResult,
  ListSessionsParams,
  McpServer,
  SessionRow,
  SessionSettings,
  SessionUpdate,
  StoredEvent,
} from "yuke:protocol";
import { createFrame, type FrameTest, folder } from "yuke:test";
import { TextEditor, TextView } from "yuke:tui";
import { settings } from "../transcript-fixtures.ts";
import { fakeContext } from "./context.ts";

/** The cell style that the default theme gives to the style group `group`, read from a draw of one cell. */
export function themeStyle(group: string) {
  using frame = createFrame({ width: 1, height: 1 }, () => ({
    draw(canvas) {
      canvas.text(0, 0, "x", group);
    },
  }));
  return frame.draw().cells[0]?.[0]?.style ?? {};
}

/** One call of `sessions.open`: the session, the tail, the signal of its handle, and its event callback. */
interface Opened {
  readonly id: string;
  readonly tail: number;
  readonly signal: AbortSignal;
  readonly onEvent: (event: SessionHandleEvent) => void;
}

export const SETTINGS = settings;

/** Save the pick `p/m` at the reasoning level `reasoning`, so a send needs no picker. */
export async function savedPick(reasoning: "high" | "off" | "low" = "high"): Promise<void> {
  await writeTextFile("choice.json", JSON.stringify({ model: { provider: "p", model: "m" }, reasoning }), {
    folder: folder(),
  });
}

/** The update of the accepted input `id` with `content`, of the user, or a notification of the plugin `ci`. */
export function accepted(id: number, content: Block[], source: "user" | "plugin" = "user"): SessionUpdate {
  return {
    kind: "inputAccepted",
    inputId: id,
    input:
      source === "user"
        ? { source: { kind: "user" }, kind: "message", content }
        : { source: { kind: "plugin", name: "ci" }, kind: "notification", content },
  };
}

/** The saved event `seq` with `blocks` and the other commit fields of `fields`. */
export function commit(seq: number, blocks: Block[], fields: Partial<Commit> = {}): StoredEvent {
  return {
    seq,
    kind: "commit",
    commit: { blocks, ...fields },
    consumed: [],
  };
}

/** A session with the settings event 1, then a reply `reply <seq>` in each event up to `last`. */
export function replies(last: number): StoredEvent[] {
  const saved: StoredEvent[] = [{ seq: 1, kind: "settings", ...SETTINGS }];
  for (let seq = 2; seq <= last; seq += 1) saved.push(commit(seq, [{ kind: "assistantText", text: `reply ${seq}` }]));
  return saved;
}

/**
 * Sessions whose saved events are `saved`: an open gives a snapshot of the last `tail`, and `events` gives a page.
 * An open of the session `missing` rejects. With `failing`, each page rejects.
 */
export function fakeSessions(saved: StoredEvent[] = []) {
  const opened: Opened[] = [];
  const pages: EventsPage[] = [];
  const created: SessionSettings[] = [];
  const inputs: (readonly Block[])[] = [];
  const changes: SessionSettings[] = [];
  const removals: number[] = [];
  const responses: [number, InteractionResponse][] = [];
  const blobs: number[][] = [];
  // The digest of each blob read, in order.
  const reads: string[] = [];
  // The saved sessions of `list` and `get`, newest first, and the params of each list.
  const rows: SessionRow[] = [];
  const lists: ListSessionsParams[] = [];
  const renames: [string, string][] = [];
  // The sessions of each `closeForAll`, in order.
  const closes: string[] = [];
  // The end of each handle, by its open. A close by another client ends the handles of its session.
  const ends = new Map<Opened, AbortController>();
  /**
   * `failing` fails each page and each `get`. `accept` holds each input until it settles, and a rejection refuses the input.
   * `cancels` counts the cancels of the handles. `removal` holds each removal until it settles, and `removed` is its
   * answer. `refuseAnswer` makes each answer throw, as for a question that another client answered. `store` holds each
   * put of a blob until it settles, and a rejection refuses the blob. `jobs` are the running jobs of each handle, and
   * `live` are the other live updates of each snapshot.
   */
  const state: {
    failing: boolean;
    accept: Promise<void> | undefined;
    cancels: number;
    backgrounds: number;
    movable: boolean;
    openFails: number;
    refuseSettings: boolean;
    renameFails: boolean;
    removal: Promise<void> | undefined;
    removed: boolean;
    refuseAnswer: boolean;
    store: Promise<void> | undefined;
    jobs: readonly Job[];
    live: readonly SessionUpdate[];
    /** The MCP servers that each handle gives. */
    mcpServers: readonly McpServer[];
  } = {
    failing: false,
    accept: undefined,
    cancels: 0,
    backgrounds: 0,
    movable: false,
    openFails: 0,
    refuseSettings: false,
    renameFails: false,
    removal: undefined,
    removed: true,
    refuseAnswer: false,
    jobs: [],
    live: [],
    store: undefined,
    mcpServers: [],
  };
  /** Give each live handle of session `id` the live update `update`. */
  const deliver = (id: string, update: SessionUpdate): void => {
    for (const [entry, end] of ends)
      if (entry.id === id && !end.signal.aborted) entry.onEvent({ kind: "update", update });
  };
  return {
    opened,
    pages,
    created,
    inputs,
    changes,
    removals,
    responses,
    blobs,
    reads,
    state,
    rows,
    lists,
    renames,
    closes,
    /** The rows of the folder `params.folder`, or of each folder. A list gives at most `params.limit` rows, else 50. */
    async list(params: ListSessionsParams = {}): Promise<{ sessions: SessionRow[] }> {
      lists.push(params);
      const folder = params.folder;
      const shown = rows.filter((row) => folder === undefined || folder === null || row.folder === folder);
      return { sessions: shown.slice(0, params.limit ?? 50) };
    },
    async get(id: string): Promise<SessionRow> {
      if (state.failing) throw new Error("disk");
      const row = rows.find((candidate) => candidate.sessionId === id);
      // As the host does, the error of an unknown session has the code of the server.
      if (row === undefined) throw Object.assign(new Error(`no session ${id}`), { code: -32_002 });
      return row;
    },
    async rename(id: string, title: string): Promise<void> {
      if (state.renameFails) throw new Error("rename failed");
      const index = rows.findIndex((candidate) => candidate.sessionId === id);
      if (index < 0) throw new Error(`no session ${id}`);
      const row = rows[index];
      if (row === undefined) throw new Error(`no session ${id}`);
      rows[index] = { ...row, title };
      renames.push([id, title]);
    },
    async create(settings: SessionSettings): Promise<string> {
      created.push(settings);
      return "s-new";
    },
    open(id: string, open: Opened): Promise<Partial<SessionHandle>> {
      const entry = { id, tail: open.tail, signal: open.signal, onEvent: open.onEvent };
      opened.push(entry);
      const end = new AbortController();
      ends.set(entry, end);
      open.signal.addEventListener("abort", () => end.abort(), { once: true });
      if (id === "missing") return Promise.reject(new Error("no session missing"));
      if (state.openFails > 0) {
        state.openFails -= 1;
        return Promise.reject(new Error("busy"));
      }
      // As the host does, the snapshot ends with the running jobs.
      const jobs = state.jobs.map((job): SessionUpdate => ({ kind: "job", job }));
      // As the host does, an open of a new session gives only its settings event.
      const fresh = id === "s-new" ? created.at(-1) : undefined;
      const events: StoredEvent[] = fresh === undefined ? saved : [{ seq: 1, kind: "settings", ...fresh }];
      let last = events.at(-1)?.seq ?? 0;
      open.onEvent({
        kind: "snapshot",
        snapshot: {
          updates: [{ kind: "settings", ...(fresh ?? SETTINGS) }, ...events.slice(-open.tail), ...jobs, ...state.live],
        },
      });
      return Promise.resolve({
        id,
        signal: end.signal,
        async sendMessage(message: { readonly content: readonly Block[] }) {
          inputs.push(message.content);
          await state.accept;
          return inputs.length;
        },
        moveJobsToBackground() {
          state.backgrounds += 1;
        },
        canMoveJobsToBackground: () => state.movable,
        mcpServers: () => state.mcpServers,
        cancelTurn() {
          state.cancels += 1;
        },
        // As the host does, new settings come as the next saved event.
        async setSettings(settings: SessionSettings) {
          if (state.refuseSettings) throw new Error("a turn runs");
          changes.push(settings);
          last += 1;
          deliver(id, { seq: last, kind: "settings", ...settings });
        },
        // As the host does, a removal sends its update before its answer.
        async removeInput(inputId: number) {
          removals.push(inputId);
          await state.removal;
          if (state.removed) deliver(id, { kind: "inputRemoved", inputId });
          return state.removed;
        },
        async putBlob(bytes: Uint8Array) {
          blobs.push([...bytes]);
          await state.store;
          return { digest: `d${blobs.length}`, len: bytes.length };
        },
        async getBlob(blob: Blob) {
          reads.push(blob.digest);
          // The digest `dN` names the blob of the put `N`.
          const bytes = blobs[Number(blob.digest.slice(1)) - 1];
          if (bytes === undefined) throw new Error(`no blob ${blob.digest}`);
          return Uint8Array.from(bytes);
        },
        async respond(interactionId: number, response: InteractionResponse) {
          if (state.refuseAnswer) throw new Error(`no open question ${interactionId}`);
          responses.push([interactionId, response]);
          // As the host does, the first answer closes the question for each handle, later through the event feed.
          queueMicrotask(() => deliver(id, { kind: "interactionClosed", interactionId }));
        },
      });
    },
    async events(_id: string, page: EventsPage): Promise<StoredEvent[]> {
      pages.push(page);
      if (state.failing) throw new Error("disk");
      const before = page.before ?? Number.POSITIVE_INFINITY;
      return saved.filter((event) => event.seq < before).slice(-page.limit);
    },
    /** Give each live handle of session `id`, by default the session of the last open, the live update `update`. */
    push(update: SessionUpdate, id = opened.at(-1)?.id): void {
      if ("seq" in update) saved.push(update);
      if (id !== undefined) deliver(id, update);
    },
    /** End each handle of session `id`, as a close by another client does. */
    close(id: string): void {
      for (const [entry, end] of ends) if (entry.id === id) end.abort();
    },
    async closeForAll(id: string): Promise<void> {
      closes.push(id);
      this.close(id);
    },
  };
}

/** Load the chat into `frame` with `sessions` and the chat `options`. Return the surface of the chat, each notice, and its service. */
export async function loadChat(
  frame: FrameTest,
  sessions: ReturnType<typeof fakeSessions> = fakeSessions(),
  catalog: { readonly list: () => Promise<ListCatalogResult> } = { list: async () => CATALOG },
  options: { readonly emptyView?: boolean } = {},
) {
  const surface = frame.surface("chat");
  const { ctx, notices, provided, fact } = fakeContext({
    name: "chat",
    tui: surface.tui,
    services: { sessions, catalog },
    signal: surface.signal,
    options,
  });
  await apply(ctx);
  const transcript = (): TextView =>
    surface.tui.widgets.list().find((mount) => mount.widget instanceof TextView)?.widget as TextView;
  const chat = provided.get("chat") as ChatService;
  return { tui: surface.tui, surface, opened: sessions.opened, notices, transcript, chat, fact };
}

/**
 * A started frame of `size` with the bundled chat loaded in it. The startup is the folder `/w` and the session `s1`,
 * unless `startup` says another one. Its disposal ends the frame.
 */
export async function openChat(
  size: { readonly width: number; readonly height: number },
  sessions: ReturnType<typeof fakeSessions> = fakeSessions(),
  startup: Parameters<typeof createFrame>[2] = { folder: "/w", sessionId: "s1" },
) {
  const frame = createFrame(size, undefined, startup);
  const chat = await loadChat(frame, sessions);
  frame.start();
  return { frame, chat, [Symbol.dispose]: () => frame[Symbol.dispose]() };
}

/** The saved row of the session `id` in `/w`, with `fields`. */
export function row(id: string, fields: Partial<SessionRow> = {}): SessionRow {
  return {
    sessionId: id,
    state: "idle",
    model: SETTINGS.model,
    folder: "/w",
    createdAt: 0,
    updatedAt: 0,
    ...fields,
  };
}

/** One ready provider `p` with the model `m` (levels default, off, high) and the model `n` (levels default, low). */
export const CATALOG = {
  providers: [
    {
      id: "p",
      name: "P",
      state: { kind: "ready", credential: { kind: "none" } },
      models: [
        {
          id: "m",
          name: "M",
          reasoning: [
            { level: "default", settings: {} },
            { level: "off", settings: { thinking: "off" } },
            { level: "high", settings: { effort: "high" } },
          ],
        },
        {
          id: "n",
          name: "N",
          reasoning: [
            { level: "default", settings: {} },
            { level: "low", settings: { effort: "low" } },
          ],
        },
      ],
    },
  ],
} as unknown as ListCatalogResult;

export const EMPTY = { text: "", selection: { anchor: 0, head: 0 }, spans: [] };

/** A fixed `Date.now` until the end of the scope. A test moves it with `now`, so a slow machine changes no duration. */
export function fixedClock(): { now: number } & Disposable {
  const real = Date.now;
  const clock = {
    now: 1_000_000,
    [Symbol.dispose]: () => {
      Date.now = real;
    },
  };
  Date.now = () => clock.now;
  return clock;
}

/** The rows of the transcript of `frame` above the rule on the composer, which is the last rule but one. */
export function transcriptRows(frame: FrameTest): string[] {
  const shown = frame.rows();
  const close = shown.findLastIndex((row) => row.startsWith("─"));
  const rule = shown.slice(0, close).findLastIndex((row) => row.startsWith("─"));
  return shown.slice(0, rule);
}

/** The composer of `chat`. */
export function composerOf(chat: Awaited<ReturnType<typeof loadChat>>): TextEditor {
  return chat.tui.widgets.list().find((mount) => mount.widget instanceof TextEditor && mount.widget.role === "composer")
    ?.widget as TextEditor;
}
