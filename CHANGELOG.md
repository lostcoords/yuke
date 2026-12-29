# Changelog

Each release has one section. The release job publishes the section of each tag as its release notes.

## Unreleased

## 0.6.1

### Features

- The report of a background job names its job: `source.job` of the input has the job id, in RPC updates, saved
  commits, and `input.before`.

### Fixes

- `yuke plugin update --all` and the update check of `/plugins` name each Git plugin that is not installed, instead of
  reporting it as up to date. The command then exits with an error. Run `yuke plugin sync` to install the plugin.

## 0.6.0

### Breaking changes

- Plugins can run on the server, in the terminal, or both. Replace `sh.yuke.entry` with `sh.yuke.server` or
  `sh.yuke.tui`. Move `uses` and `provides` into the part that needs them. See [Move an old plugin](docs/guide/plugins.md#move-an-old-plugin).
- `ServerApply` and `TuiApply` replace `PluginApply`. Their contexts are `ServerContext` and `TuiContext`.
  Use `ctx.tui` instead of `ctx.get("tui")`. Only server plugins can call models with `yuke:ai` or use `notifyModel`.
- The two parts cannot share module variables. A terminal plugin receives events only for its sessions and their subagents.
- `createHost` takes plugin entries with `{ name, server, tui }`. `SessionHandle.respond` returns a promise.
  `WaitOptions` replaces `AskOptions` and `ClientRequestOptions`.
- Removing a `setRequestHandler` handler restores the previous handler. `wrap` returns rows with `from` and `to`
  instead of `start` and `end`.
- In Rust, `yuke_js::Sessions` now uses `request` and `notify` for protocol messages. The TypeScript `Sessions`
  methods keep their names.
- In `providers.json`, a model override changes only the fields it specifies, including individual `limits` and
  `flags`. For example, changing `contextWindow` preserves the model's prices. A `null` field is an error.

#### RPC clients

- Use matching client and server builds. The protocol version stays at 1.
- `session/new`, `session/fork` and `session/load` subscribe the client to the session and its subagents.
  Use `session/unsubscribe` to leave. `session/close` closes the session for everyone.
- When no client or plugin holds a session and no turn is running, the server closes it after 30 seconds.
  If a job is running, the server waits `sessionIdleMinutes` instead, then stops the job.
- `session/load` takes `history` instead of `after`. Pass `{ kind: "tail", limit }` or `{ kind: "after", after }`.
  Read the initial `settings` update instead of `SessionSnapshot.settings`.
- `login/cancel` replaces `auth/cancelLogin` and `mcp/cancelLogin`. Read job and MCP server updates instead of
  calling `job/list` or `mcp/list`.
- Call `extension/serve` to receive plugin requests. `request/cancel` replaces `extension/cancel`.

### Features

- Start a server with `yuke --rpc --listen unix://PATH`. Run `yuke --connect unix://PATH` in each terminal.
  Join a session mid-turn to see the answer and tool output so far. `/quit` disconnects without stopping the turn.
- The terminal runs on its own thread and accepts input while the server is busy.
- `/reload` and `profile/reload` wait for active turns. `/reload tui` reloads only the terminal plugins, even during a turn.
- Slash commands accept aliases. `/clear` starts a new session, just like `/new`.
- Skills with `disable-model-invocation: true` no longer appear in the model prompt.
- RPC clients can wait for a turn with `session/waitForIdle`, call a plugin with `extension/request` and page
  through saved events with `session/events`, even after a session closes.
- `opened` and `loaded` mark the start and end of a snapshot. `background` reports whether a tool can run in the
  background. `extensionState` carries plugin state. `state` and `toolStarted` include `startedAt`.
- RPC adds `catalog/changed` and `profile/reloaded` notifications. `plugin/list` reports `failures` and flags
  unused options with `ignoresOptions`. Session request errors include the protocol error code.

### Fixes

- A stuck plugin no longer prevents shutdown. Each plugin cleanup has 5 seconds. A cancelled turn waits
  up to 5 seconds for a tool or job that ignores cancellation.
- `--connect` works even if the terminal's `providers.json` is invalid. The server supplies the providers.
- `/new` takes effect even if the previous session is still loading. Opening a session no longer misses events
  that arrive during the load.
- The composer keeps keystrokes typed during startup. On quit, yuke waits for pending requests before it exits.
- If the terminal loses its connection, yuke prints unsaved text without control characters. Check the session
  before resending a message: the server might have accepted it before the connection closed.
- A terminal reload waits up to 5 seconds for a send, recall or image paste. If the wait expires, yuke keeps
  the text and warns about unfinished work. Paste any missing image again.
- When a session disappears, the composer removes its images in one step and keeps the text. Reloading plugins
  releases images that the old plugins left open.
- If a plugin fails during session setup, its job report no longer starts a turn.

## 0.5.1

### Breaking changes

- `Ended` replaces `TurnEnd` in `yuke:protocol` and transcript entries. It adds `durationMs` for the whole turn. Old
  sessions use 0.

### Features

- Completed turns show their duration: `Worked for 1m 12s`.

### Fixes

- Use half-block images in herdr to avoid pane lag.
- Fit kitty image uploads to their first draw, up to 768 pixels per side.
- After suspend/resume, upload images only when they draw.

## 0.5.0

### Breaking changes

- A new session stays out of the store until its first input, blob, rename, fork, or child. Until then,
  `session/list` and `sessions.list` do not show it, and `session/get` and `sessions.get` show it only while it is
  open. A close before the save leaves nothing. This includes the close of an idle session after 30 seconds.
- The TUI quits with `ctrl+c` two times within one second. `ctrl+q` is gone. A `ctrl+c` that does something else, such
  as clearing the draft, closing a dialog, or stopping the turn, does not count.
- `yuke:test`: scripted tests use fixed `test/*` models. The default model is `test/messages`, not
  `minimax/MiniMax-M3`.

### Plugin API

- `yuke:tui`: `tui.createLiveImage` gives a `LiveImage` for a live pane, such as a simulator. `update(bytes)` replaces
  the frame in place, and the old frame stays until the new one shows. When frames come faster than the terminal
  shows them, only the newest one shows.
- `yuke:tui`: in a modal, `ctrl+c` does what `esc` does. A plugin binding of `ctrl+c` in `root` or `global` runs one
  second late, after the quit sequence ends.
- `yuke:tui`: when a binding of one key is deeper than a sequence that starts with the same key, the binding runs
  first. When its command gives `false`, the sequence waits for its next key.

### Features

- With a saved model choice, the chat opens its session at the start and after `/new`, so the MCP servers start and
  `/mcp` works before the first message. A quit shows the `yuke -r` command only when the session holds a message.
- A plugin that loads late also runs in the sessions that are already open, and a turn waits until every plugin has
  loaded.

## 0.4.0

### Breaking changes

- `yuke:process`: `stdout` and `stderr` throw for a `"null"` stream, as in Deno.
- `yuke:net` follows Deno: `transport: "unix"` is required, `write` gives a count, a listener has `addr`, and the types
  are `UnixConn`, `UnixConnectOptions`, and `UnixListenOptions`.
- The web globals drop parts that plugins do not use: event phases, `capture`, `composedPath`, and `timeStamp`; the
  legacy codes of `DOMException`; `Response.error()`, `Response.redirect()`, and `Response.type`; the `size` strategy,
  `desiredSize`, `closed`, and `preventCancel` of streams; and `TextEncoder.encodeInto`.
- `yuke:tui`: `Markdown.rows(width)` takes no row limit.
- `yuke:test` no longer exports `ScriptedCall`, `ReplyOptions`, and `CallsOptions`.
- `ctx.addListener("session.opened", …)` gives the open sessions to a late listener after the call, not during it.

### Plugin API

- `yuke:process`: `Command.spawn()` streams the output of a running program, as in Deno.
- `yuke:tui`: images as on the web: `tui.createImageBitmap`, `Canvas.drawImage`, and `ImageBitmap.close`, with
  `tui.imageRows` and image rows in a `TextRow`.
- `yuke:tui`: `truncate` cuts a text to a width with `…`.
- A session handle has `getBlob(blob)`.

### Features

- The chat shows images: of messages, and of tool results such as a `read` of an image. kitty, Ghostty, and the
  terminals built on them show the image itself; other terminals with 24-bit color show half-blocks.
- An `@` path that starts with `./`, `../`, `~/`, or `/` lists that folder, also outside the session folder.

### Fixes and speed

- `read`, `write`, and `edit` resolve `~/` against the home folder.
- The mouse wheel scrolls without moving the focus, and a sideways wheel scrolls the right way.
- After ctrl+z and `fg`, yuke redraws at the new size of the window.
- The terminal probe waits up to 1 s, so ssh and tmux get their keys right.
- A frame takes less time and writes fewer bytes.

## 0.3.0

### Breaking changes

- The TUI shows one session and its subagents. The panes and their `ctrl+k` keys are gone: run yuke in more terminals.
- `/new` and `/sessions` close the old session, so its commands and subagents stop. While work runs, yuke asks first.

### Plugin API

- `tui.setMain` replaces `tui.panes` and `tui.views.add`.
- `chat.sessionId()` replaces `chat.sessionIdOf(view)`, and `chat.addChildLabel` replaces `chat.addReadOnly`.
- `ChatPane` is `ChatView`, and `addPaneWatcher` is `addViewWatcher`.

### Fixes and speed

- A question of the main session shows while you watch a subagent.

## 0.2.0

### Breaking changes

- A tool result keeps the `bytes` of its media without a copy, and a tool keeps its `inputSchema` without a copy. Do
  not change them after you give them to yuke.
- `sessions` and `catalog` reject the promise when yuke refuses an argument, such as a malformed session id. Before,
  they threw at the call.
- `McpServerState` has the new kind `needsLogin`. A `switch` over all kinds needs a case for it.
- A TUI or chat listener that you add twice runs twice. Each remover removes only its own add. Before, yuke kept one
  entry, and one remover removed both.

### Features

- `yuke update` (also `yuke upgrade`) installs the newest release of your channel (stable or nightly), or the
  release that you name.
- The installer takes `YUKE_VERSION` to install one release. It checks each download against `SHA256SUMS`.
- MCP servers can be remote. An entry with `url` connects over Streamable HTTP and sends its `headers` on each
  request, with `${NAME}` expanded.
- Remote MCP servers can use OAuth. In the TUI, `/mcp` lists the servers and logs in to them, and
  `/mcp logout <server>` removes a login. RPC clients use `mcp/login` and the related methods.
- The chat shows a title for each built-in tool (`Read`, `Write`, `Edit`, `Exec`, `Stop`). A plugin tool sets its
  title with `hints.title`.
- The TUI renders tables, code blocks, and quotes inside list items.

### Plugin API

- `yuke:test`: `createHost({ frame })` gives each plugin under test a terminal on the frame. The frame shows host
  notices. A test can load a bundled plugin (`{ bundled: "chat" }`) and give it a `dataDir`.
- `yuke:test`: `FrameTest` has `rows()`, `click()`, and `drag()`.
- `yuke:test` options accept `undefined` for optional fields.
- `Transcript.jobs` holds the running background jobs.

### Fixes and speed

- The chat pane no longer fails when its session closes while history loads.
- yuke reuses an HTTP connection for 60 seconds, so repeated requests to a host start faster.
- On networks where IPv6 drops packets, yuke falls back to IPv4 after 250 ms. Before, it could hang for about 75
  seconds.

## 0.1.1

- `yuke:chat` exports the chat building blocks again: `ChatSession`, `ChatComposer`, `ChatQuestions`,
  `ChatCompletions`, `ChatWorking`, `ChatDocument`, `slashCompletions`, and `composerRows`.
- `TextEditor.screenAt` and `TextView.screenAt` give the cell of a position again.

## 0.1.0

The first release of yuke: a fast, hackable coding agent with a TUI that you change with TypeScript plugins.

- One native binary for macOS and Linux, on x86-64 and arm64. Windows works through WSL.
- TypeScript plugins add commands, keys, themes, panes, tools, and hooks. The bundled chat is a plugin too, so you can
  replace it.
- MCP servers over stdio.
- Built-in providers with an API key, ChatGPT and Grok account logins, and other servers in `providers.json`.
- Sessions save to disk. Resume, fork, or compact a session.
- `yuke -p` runs one task in a script or CI. `yuke --rpc` serves the JSON-RPC protocol to other frontends.
- `yuke plugin add` installs plugins from Git, and `plugins.lock` pins each one to a commit.

### Upgrade from a preview build

The alpha and nightly builds were previews, and 0.1.0 breaks their formats:

- Delete `~/.local/share/yuke/sessions` and `~/.local/share/yuke/sessions.jsonl`.
- Write the keys of `providers.json` in camelCase, such as `baseUrl`. The values stay as they were.
- Many plugin API names changed, such as `cwd` to `folder`. Run `tsc` on a plugin to find them.
