# Changelog

Each release has one section. The release job publishes the section of each tag as its release notes.

## Unreleased

### Breaking changes

- A new session is open at once, but the store saves it only with its first input, blob, rename, or the create of a
  child. Until then, `session/list` and `sessions.list` do not show it, and its close leaves nothing. A session that
  nothing holds still closes by itself after 30 seconds, so an unused new session is gone after that.
  `session/get` and `sessions.get` give the row of such a session while it is open. A fork of such a session saves it
  first. This applies to `session/new` and `sessions.create`.
- `yuke-agent`: a `SessionWriter` changes the settings and commits. `Store::create_session` takes the session id and
  gives only the writer. `Store::fork_session` and `Store::open_session` give the `Opened` session and its writer.
  `Store::read_session` opens a session only to read it. `Lease`, `Access`, `Opened::lease`, `Store::open`,
  `Store::commit`, `Store::set_settings`, and `Session::create` are gone. `Session::new` keeps a new session in memory,
  and `Session::save` writes it. `Opened::replay` and `fork_cut` give the replay and the fork cut that each store
  shares. `yuke-protocol` adds `SessionId::created_at`.
- The TUI quits with `ctrl+c` two times within one second. `ctrl+q` is gone. A `ctrl+c` that clears the draft, closes a
  dialog, drops the selection, goes back to the main session, or stops the turn does not count. In the dialog "Stop
  everything and quit?", `ctrl+c` stays.

### Plugin API

- `yuke:test` uses fixed `test/*` models for scripted tests. The default model is `test/messages`.
- `yuke:tui`: when a binding of one key is deeper than a sequence that starts with that key, the sequence waits after
  the command of the binding gives `false`. In a modal, `ctrl+c` is `esc`. A plugin binding of `ctrl+c` in `root` or
  `global` runs after the one second of the quit sequence.
- `yuke:tui`: `tui.createLiveImage` gives a `LiveImage` for a live pane. `update(bytes)` replaces its frame in place:
  the terminal keeps one image, the old frame stays until the new one shows, and only the newest waiting frame shows.
  With kitty images and a terminal that gives its cell size, a frame fits the pixels of the cells of the draw before
  it. Before the first draw, a frame fits 768 by 768 pixels.

### Features

- With a saved model choice, the chat opens its session at the start and after `/new`. The MCP servers start, and
  `/mcp` works, before the first message. A quit names the `yuke -r` command only when the session holds a message.
- A plugin that loads after a session opened runs its `session` in that session too, and a turn waits until each
  plugin has loaded. The session of the start, of `--resume`, and of `--continue` has every plugin.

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
