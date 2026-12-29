/**
 * The bundled plugin `mcp` adds `/mcp`. It lists the MCP servers of the shown session with their states. A
 * server that needs a login opens a dialog with the page of the login, and a field for the address of the redirect for
 * a browser that cannot reach yuke. `/mcp logout <server>` removes the stored login of a server.
 */

import { openLoginDialog } from "yuke:internal/bundled/login-dialog";
import { mcp as logins, type McpLogins } from "yuke:internal/sessions";
import type { TuiContext } from "yuke:plugins";
import type { McpServer, McpServerState, SessionId } from "yuke:protocol";

/** The text of a server state in a list. */
function stateText(state: McpServerState): string {
  switch (state.kind) {
    case "connected":
      return `connected · ${state.tools} ${state.tools === 1 ? "tool" : "tools"}`;
    case "connecting":
      return "connecting";
    case "needsLogin":
      return "needs login";
    case "failed":
      // An error can hold the last lines of the program, and the list shows one line.
      return `failed · ${state.error.split("\n")[0] ?? ""}`;
    case "disabled":
      return "disabled";
    case "untrusted":
      return "not trusted";
  }
}

/** The MCP servers of the session `id` now. */
async function serversOf(ctx: TuiContext, id: SessionId): Promise<readonly McpServer[]> {
  const stop = new AbortController();
  try {
    const handle = await ctx.get("sessions").open(id, { tail: 0, signal: stop.signal, onEvent: () => {} });
    return handle.mcpServers();
  } finally {
    stop.abort();
  }
}

/** Run the login of `server` in a dialog. */
function openServerDialog(ctx: TuiContext, sessionId: SessionId, server: string, mcp: McpLogins): Promise<void> {
  return openLoginDialog(ctx, {
    title: server,
    name: server,
    start: (signal) => mcp.login(sessionId, server, { signal }),
    // The URL is long, and a part of it looks like a link that the user can open. So the dialog shows only the host.
    rows: (login) => [
      `Press o to open the login page of ${new URL(login.url).host} in the browser,`,
      "or u to copy its URL.",
    ],
    key: {
      key: "p",
      label: "paste address",
      // An address that is not the redirect of the login keeps the field open with the reason.
      run: (login, signal) => {
        void ctx.tui.prompt({
          title: "Address of the redirect",
          placeholder: "http://127.0.0.1:…/callback?code=…",
          signal,
          onSubmit: async (text) => {
            const address = text.trim();
            if (address === "") throw new Error("type the address first");
            await login.complete(address);
          },
        });
      },
    },
  });
}

/** Act on the choice of `server`: a login for a server that needs one, else a notice. */
function choose(ctx: TuiContext, sessionId: SessionId, server: McpServer, mcp: McpLogins): void {
  if (server.state.kind === "needsLogin") void openServerDialog(ctx, sessionId, server.name, mcp);
  else if (server.state.kind === "failed") ctx.notify("error", `${server.name} failed: ${server.state.error}`);
  else ctx.notify("info", `${server.name} needs no login`);
}

/** Run `/mcp`. `args` is the text after the command: empty, a server name, or `logout <server>`. */
async function run(ctx: TuiContext, args: unknown, mcp: McpLogins): Promise<void> {
  const sessionId = ctx.get("chat").sessionId();
  if (sessionId === undefined) {
    ctx.notify("info", "No session is shown");
    return;
  }
  const words = typeof args === "string" ? args.trim() : "";
  const logout = /^logout(?:\s+(.*))?$/.exec(words);
  if (logout !== null) {
    const name = logout[1];
    if (name === undefined) {
      ctx.notify("error", "Name the server: /mcp logout <server>");
      return;
    }
    try {
      await mcp.logout(sessionId, name);
      ctx.notify("info", `Logged out · ${name}`);
    } catch (error) {
      ctx.notify("error", `The logout failed: ${String(error)}`);
    }
    return;
  }
  const servers = await serversOf(ctx, sessionId);
  if (servers.length === 0) {
    ctx.notify("info", "The session has no MCP servers");
    return;
  }
  if (words === "") {
    const server = await ctx.tui.select({
      items: servers,
      title: "MCP servers",
      label: (item) => `${item.name} · ${item.source}`,
      detail: (item) => stateText(item.state),
    });
    if (server !== undefined) choose(ctx, sessionId, server, mcp);
    return;
  }
  const server = servers.find((item) => item.name === words);
  if (server === undefined) ctx.notify("error", `The session has no MCP server ${words}`);
  else choose(ctx, sessionId, server, mcp);
}

/** A test gives fake logins as `mcp`. */
export function apply(ctx: TuiContext, mcp: McpLogins = logins): undefined {
  ctx.tui.commands.add({
    name: "mcp",
    slash: "mcp",
    argumentHint: "[server | logout <server>]",
    description: "List the MCP servers, log in to one, or log out",
    run: (args) => run(ctx, args, mcp),
  });
  return undefined;
}
