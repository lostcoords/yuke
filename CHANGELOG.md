# Changelog

Each release has one section. The release job publishes the section of each tag as its release notes.

## Unreleased

### Breaking changes

- A plugin has a server part and a terminal part. The manifest names each one:
  `"sh.yuke": { "server": "./server.ts", "tui": { "entry": "./tui.ts", "uses": ["chat"] } }`. The fields `entry`, `uses`,
  and `provides` of `sh.yuke` are errors now: `entry` belongs to each part, and `uses` and `provides` to its object. Each
  part has its own JavaScript engine, so the parts share no variable. They talk with `ctx.server.request`,
  `setRequestHandler`, and `setClientState`. See "Move an old plugin" in the guide "Plugins".
  - `ServerContext` and `TuiContext` replace `PluginContext` in the `apply` of each part. `ctx.tui` replaces
    `ctx.get("tui")`, and it is always present in a terminal part.
  - A terminal part hears only the sessions that its terminal opened and the ones that work for them. `notifyModel`
    and `yuke:ai` work only in a server part. `SessionHandle.respond` returns a promise.
  - `createHost` of `yuke:test` takes `{ name, server, tui }`, with the exports of each part.
  - The remover of `setRequestHandler` brings the earlier handler back, instead of removing the handler.
  - `WaitOptions` replaces `AskOptions` and `ClientRequestOptions` in `yuke:plugins`.
  - Each row of `wrap` in `yuke:tui` has `from` and `to` in place of `start` and `end`.
- A cleanup of a plugin has 5 seconds. Then yuke goes on without it, and a notice names the plugin.
- RPC: many clients can use one socket at the same time. A client gets the updates of the sessions that it subscribes
  to with `session/new`, `session/fork`, or `session/load`. `session/unsubscribe` leaves a session, and
  `session/close` closes it for every client. A session that no client subscribes to and no plugin holds closes by
  itself when it runs no turn: after 30 seconds, or after `sessionIdleMinutes` of `config.json` while a job runs.
  Before, a client held each session open until `session/close`.
- RPC: `login/cancel` replaces `auth/cancelLogin` and `mcp/cancelLogin`, and `job/list` and `mcp/list` are gone.
- RPC: a client answers the requests of a plugin only after `extension/serve`. `request/cancel` replaces
  `extension/cancel`.
- RPC: `profile/reload` waits for the running turns. Before, it failed.
- A model entry of `providers.json` with the ID of an earlier model changes only the fields that it writes, also
  each field of `limits` and `flags`. Before, it replaced the whole model, so an entry that set `contextWindow` lost the
  prices, the efforts, and the flags of the model. A `null` model field is now an error.
- `SessionSnapshot` of `yuke:protocol` has no `settings`. The settings come first in its updates, as a live
  `{ kind: "settings" }` update. A saved `settings` event after it replaces it.
- RPC: `session/load` takes `history` in place of `after`: `{ kind: "tail", limit }` for the last saved events, or
  `{ kind: "after", after }` for the events after the last event that the client has. The load sends a live `settings`
  update before the saved events.

### Features

- `yuke --connect unix://PATH` joins the TUI to a running server of `yuke --rpc --listen`. The sessions go on after a
  quit, and many terminals can show and use the same session. A terminal that joins during a turn sees the answer and
  the tool output so far.
- The TUI runs on its own thread, as a client of the server. The keys and the screen work while a plugin or a session
  is busy.
- `/reload` waits for the running turns, and your draft stays. `/reload tui` loads only the terminal parts of the
  plugins, also during a turn.
- RPC: `session/waitForIdle`, `extension/request` from a client to a plugin, and the notifications `catalog/changed`
  and `profile/reloaded`. New updates: `opened` starts each snapshot and `loaded` ends it,
  `background` tells whether a tool call can move to the background, and `extensionState` holds what a plugin shows for
  a session. `state` and `toolStarted` have `startedAt`.
- RPC: `plugin/list` has the `failures` of the plugins, and `loaded` has `ignoresOptions`.
- RPC: a client also gets the sessions that work for its sessions, such as subagents.
- RPC: `session/events { sessionId, before?, limit }` gives a page of the saved events, also of a closed session.
- A command of `yuke:tui` takes `aliases`, more slash words that run it. The list of slash commands shows one row,
  such as `/new (clear)`, and finds it by each word. `/clear` is an alias of `/new`.
- The prompt leaves out a skill with `disable-model-invocation: true`, as Claude Code does.
- A request of a session that the server refuses rejects with the code of the refusal in the error.

### Fixes

- A plugin that never ends no longer blocks a quit. `ctrl+c` stops a loop of a terminal part, SIGTERM and SIGHUP reach a
  yuke whose plugin loops, and a signal or the end of stdin ends a hanging plugin load or reload.
- At a shutdown, the sessions close together, so the cleanups of their plugins share one 5-second limit, and only the
  code that blocks a close is stopped.
- `yuke --connect` starts with a bad local `providers.json`, because its terminal needs no providers.
- `/new` during a load starts a new session, and the old open does not bring the old session back. An open during the
  create of a session wins, and a message replaces an empty session that is gone.
- A quit saves the last message and waits for the running requests.
- A second view of a session gets each event that the server saves while it opens.
- When the interface ends with an error, such as at the end of the server of `--connect`, yuke prints the unsaved text
  of the draft, without its control characters.
- A cancelled turn waits at most 5 seconds for a tool or a job that ignores the cancel, then goes on.
- A reload of the terminal parts waits for a running send, a recall, and an image paste of the chat, with no time
  limit, and the draft keeps what they bring. The terminal that reloads does not wait for the cleanups of the old
  plugins.
- An image of a session that is gone leaves the draft without the image, with a notice; the text stays.
- A reload frees the images that the old plugins left open.
- A failed setup of a plugin's session drops the job report and starts no turn.
- The keys that you type while yuke starts go to the composer.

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
