---
description: Install plugins, and write them with a server part, a terminal part, cleanup, services, and host events.
---

# Plugins

A plugin adds session behavior, a part of the TUI, or both. See [Your first plugin](first-plugin.md) for a small example.

## Install plugins

The `plugins` list in [`config.json`](config.md) loads your plugins, in order. Each entry is a local folder or a Git repository.

```json
{
  "plugins": [
    "./plugins/hello",
    { "path": "./plugins/my-plugin", "options": { "greeting": "hi" } },
    { "git": "https://github.com/lostcoords/yuke-plugins", "folder": "plugins/vim" }
  ]
}
```

An entry is a path, or an object with `path` or `git`:

| Key | Default | Description |
|---|---|---|
| `path` | — | A folder with a `plugin.json`. A relative path starts in the profile folder. |
| `git` | — | The URL of a Git repository, as `git` takes it. |
| `folder` | The repository root | The plugin folder in the repository. |
| `ref` | The default branch | The branch, tag, or commit to follow. |
| `options` | — | The options of the plugin. |

yuke never downloads a plugin at startup. For a Git plugin that you add to `config.json` by hand, run `yuke plugin sync` or use `/plugins` in the TUI.

A plugin that does not load does not stop the others. This covers a plugin that is not installed, has a bad `plugin.json`, or fails in its code. yuke loads the other plugins, and it gives one error notice. For one failed plugin, the notice reads "Plugin NAME did not load: REASON". For more plugins, it names them: "2 plugins did not load: a, b · /plugins or `yuke plugin list` shows why". `/plugins` shows why each one failed. A bad `config.json` or `plugins.lock` stops the start.

| Command | Description |
|---|---|
| `yuke plugin add URL [NAME...]` | Add the plugins of a Git repository to `config.json` by the names of their `plugin.json`, install them, and lock their commit in `plugins.lock`. yuke finds the folder of each one. A repository with one plugin needs no name. `--ref` selects the branch, tag, or commit to follow. |
| `yuke plugin remove NAME` | Remove a plugin from `config.json` and `plugins.lock`. Its files stay on disk. |
| `yuke plugin list` | Show each plugin and its state: local, installed at a commit, not installed, or failed with the reason. |
| `yuke plugin sync` | Install the locked commits, and lock each new Git plugin. If a plugin does not install, sync installs the others and then fails with the reason of each one. With `--locked`, fail instead when `plugins.lock` does not match `config.json`. |
| `yuke plugin update NAME...` | Show the new commits of each plugin's ref that change its folder, and ask before it moves the lock. If update cannot check a plugin, it updates the others and then fails with the reason of each one. `--all` updates every Git plugin, and `--yes` skips the question. Without `--yes`, it needs a terminal for the question. |

In the TUI, `/plugins` shows your plugins in three sections. **Needs attention** shows each plugin that is not installed or does not load, with the reason. **Git** and **Local** show the others. The state of a plugin is `loaded`, `reload loads it`, `failed`, or `not installed`.

| Key | Action |
|---|---|
| `s` | Install each Git plugin that is not installed. |
| `c` | Check each Git plugin for new commits, and show them before the update. |
| `u` | Check the selected Git plugin for new commits. |
| `a` | Add a plugin. Paste the URL of a Git repository, and select a plugin when the repository has more. |
| `d` | Remove the selected plugin. Its files stay on disk. |
| `r` | Reload, so the changes load. |

A plugin runs with your user rights. Read its source before you install it.

## Bundled plugins

yuke loads these plugins before yours. A bundled plugin adds the slash commands in the last column. See [Use the TUI](use.md) for the commands and the keys.

| Plugin | What it does | Options | Slash commands |
|---|---|---|---|
| `compaction` | Summarizes old context, in every mode. To compact earlier, [lower the window of the model](providers.md#change-a-built-in-provider). | — | — |
| `themes` | Loads and selects themes. | — | `/themes` |
| `chat` | Draws the chat and provides the `chat` service. | `emptyView`: boolean, default `true`. Set `false` to hide the header of an empty chat. | `/model`, `/new`, `/clear`, `/rename` |
| `sessions` | Browses saved sessions. | — | `/sessions` |
| `files` | Completes `@` file paths in a chat draft. | — | — |
| `bar` | Draws the status bar. | `hide` and `order`: lists of item keys, such as `"core:keys"`. | — |
| `toasts` | Shows notices and their history. | — | `/messages` |
| `login` | Connects providers from the TUI. | — | `/login`, `/logout` |
| `mcp` | Lists the MCP servers of the session and logs in to them. | — | `/mcp` |
| `plugins` | Manages your plugins with the `/plugins` dashboard. | — | `/plugins` |

The TUI core adds `/quit` and `/reload [tui]`. These two do not belong to a plugin.

Use `disable` to turn off a bundled plugin, and `bundled` to give it options:

```json
{
  "disable": ["toasts"],
  "bundled": { "bar": { "hide": ["core:keys"] }, "chat": { "emptyView": false } }
}
```

A name in `disable` or `bundled` must be the name of a bundled plugin. Another name stops the start.

To replace a bundled plugin, disable its name and add your own plugin with the same name. Your plugin must provide the services that other plugins use from the old plugin. The bundled `sessions`, `files`, and `mcp` plugins use the `chat` service. If you disable `chat`, provide a `chat` service, or disable `sessions`, `files`, and `mcp` too.

## The two parts

yuke has a server and its clients. The server runs the sessions, the tools, and the logins. The TUI is a client: it shows them. So a plugin has up to two parts:

| Part | Where it runs | What it does |
|---|---|---|
| `server` | Beside the sessions, in every mode | Model tools, engine hooks, session jobs, model requests, and files of the plugin |
| `tui` | In the terminal interface only | Commands, keys, views, status items, and themes |

Each part has its own JavaScript engine, and the TUI runs on its own thread. A slow server part does not stop the keys and the screen.

- The parts share no variable, also when both import the same file. Each part gets its own copy of the module.
- The parts talk with [requests and states](#talk-between-the-parts).
- Put work on files, logins, and programs in the server part. The files of the user are on the machine of the server.

A plugin with one job needs one part. A theme has only a `tui` part, and a plugin with a model tool has only a `server` part.

## Move an old plugin

An old plugin has one entry module. This version has a server part and a terminal part:

| Old | New |
|---|---|
| `"sh.yuke": { "entry": "./index.ts", "uses": ["chat"], "provides": ["acme.notes.v1"] }` | `"sh.yuke": { "server": "./server.ts", "tui": { "entry": "./tui.ts", "uses": ["chat"], "provides": ["acme.notes.v1"] } }`. Each part holds its own `entry`, `uses`, and `provides`. Top-level `entry`, `uses`, and `provides` are errors. |
| `apply(ctx)` with `PluginContext` | Split it: UI in `apply(ctx)` of the terminal part (`TuiContext`), tools and hooks in `session(s)` of the server part (`SessionContext`), and services and process listeners in `apply(ctx)` of the server part (`ServerContext`). See [Entry points](#entry-points). |
| `ctx.get("tui")` | `ctx.tui`, which a terminal part always has. |
| A module variable shared by the UI and the session | `ctx.server.request` in the terminal part and `setRequestHandler` in the server part, or `setClientState` and `ctx.server.state`. The parts have separate engines. See [Talk between the parts](#talk-between-the-parts). |
| `ctx.sendClientEvent` and a listener of every session in one `apply` | `sendClientEvent` and `addListener` of the server part's `apply`. A terminal part hears only the sessions that its terminal opened. |
| `yuke:ai` and `notifyModel` | Server part only. |
| `createHost({ frame, plugins: [{ name, apply, session, optionsSchema, uses, provides }] })` | `createHost({ frame, plugins: [{ name, server, tui }] })`, with the exports of each part. See [Test and debug](#test-and-debug). |
| `yuke -p` and `yuke --rpc` | Run only the server parts. The terminal parts run only in the TUI. |

## Plugin manifest

Each plugin folder has a `plugin.json`. yuke reads these fields:

```json
{
  "name": "notes",
  "extensions": {
    "sh.yuke": {
      "server": "./server.ts",
      "tui": { "entry": "./tui.ts", "uses": ["chat"] }
    }
  }
}
```

| Field | Meaning |
|---|---|
| `name` | Required. One folder name: not empty, not `.` or `..`, and with no `/` or `\`. It is the source of the notices, the prefix of the commands, and the name of the data folder `plugins/<name>/`. |
| `extensions["sh.yuke"]` | Optional. The parts for yuke: `server`, `tui`, or both. |

A part is the path of its entry module, or an object with these fields:

| Field of a part | Meaning |
|---|---|
| `entry` | Required. The entry module, as a path in the plugin folder. It is a `.ts` or a `.js` file. |
| `uses` | The services that the part reads with `ctx.get`. See [Services](#services). |
| `provides` | The services that the part publishes with `ctx.provide`. |

A plugin can ship only a `skills` folder. Leave out both parts, and the plugin adds the skills of its folder. See [AGENTS.md and skills](instructions.md#skills).

yuke ignores the other fields of `plugin.json` and the other keys of `extensions`. A field of `sh.yuke` that yuke does not know is an error, and the plugin does not load.

These rules make a plugin fail to load:

- The `name` is not a folder name.
- Another plugin has the same name. A bundled plugin has the same name, and it is not in `disable`.
- `provides` names `sessions` or `catalog`. These services belong to yuke.
- The same part of another plugin provides a service of `provides` already.

When only the terminal part fails, the server part still runs, and the notice reads "The terminal part of plugin NAME did not load: REASON".

## Entry points

The entry module of a part exports these names. All types are in `yuke:plugins`:

| Export | Part | Scope | Context |
|---|---|---|---|
| `apply(ctx)` | `server` | Once per load of the plugin | `ServerContext` |
| `session(s)` | `server` | Once per open session | `SessionContext` |
| `apply(ctx)` | `tui` | Once per load of the plugin | `TuiContext`, with `ctx.tui` and `ctx.server` |
| `optionsSchema` | Both | The check of the plugin options | `ObjectSchema` from `yuke:tools` |

Use `session` for model tools, engine hooks, and session jobs. Use `apply` for the rest.

Without `optionsSchema`, a plugin accepts no options. With a schema, use `Infer<typeof optionsSchema>` from `yuke:tools` as the type parameter of the contexts. The host validates and freezes the options before setup. When both parts read options, export the schema from both entries. Each part with a schema gets the whole options of the plugin.

Opening a session does not wait for `session`. The first request for its tools waits. A plugin that loads after a session opened runs its `session` in that session too, and a turn waits until each server part has loaded, so no model request misses a plugin. So the `apply` of a server part must not wait for a turn.

The server parts load first. So the `apply` of a terminal part can send a request to its server part and wait for the answer.

## Talk between the parts

The server part answers requests with `setRequestHandler`. The terminal part sends them with `ctx.server.request`:

<<< @/snippets/parts/server.ts

<<< @/snippets/parts/tui.ts

All data crosses as JSON, so `undefined` arrives as `null`, and a class instance arrives as a plain object. Export the types of the data from one module, and import them with `import type`.

| Server part | Terminal part | Use |
|---|---|---|
| `ctx.setRequestHandler(name, handler)` | `ctx.server.request(name, data)` | A question about the whole plugin |
| `s.setRequestHandler(name, handler)` | `ctx.server.request(name, data, { sessionId })` | A question about one open session |
| `s.setClientState(state)` | `ctx.server.state(sessionId)` and `ctx.server.addStateListener(listener)` | A value that a view shows, such as a counter of the session |

- A handler that throws rejects the request with the message of the throw. The answer carries no other field of the error.
- An abort of `options.signal` aborts the signal of the handler.
- A state is the newest value only. `ctx.server.state` answers at once, so a view can read it in each frame.
- Another client of `yuke --rpc` can use the same requests and states. See [Embed with RPC](rpc.md#plugin-events-and-requests).

## Lifecycle

Each entry function can return a cleanup function, or a promise for one. This entry module returns cleanup for a host listener:

<<< @/guide/examples/lifecycle.js

`ctx.signal` aborts when the plugin fails to load or its part closes. `s.signal` aborts when the session closes or that plugin's `session` fails. Pass the signal to I/O, and stop timers in cleanup.

Session close runs the `session` cleanups. The close of a part runs its `apply` cleanups, last plugin first. A failed cleanup sends a notice and does not stop the others.

A cleanup has 5 seconds. Then yuke goes on without it, and a notice names the plugin. The same limit holds for a session job that ignores its signal. A failed `session` setup removes only that plugin's tools and hooks from the session.

Module state lasts until the next reload. Use `ctx.dataDir` for files that must survive a reload. Only the server part should use it: with `yuke --connect`, the terminal part has the data folder of its own yuke.

## Services

A service shares a typed value between the same parts of plugins: a server part gives a service to server parts, and a terminal part to terminal parts.

- The provider names the service in `provides` of its part in `plugin.json`.
- The provider publishes the value with `ctx.provide(name, value)` during `apply`.
- A consumer names the service in `uses` of its part.
- The consumer reads the value with `ctx.get(name)`.
- The provider adds the type of its service to the `Services` interface of `yuke:plugins`.

yuke orders the plugins itself: it loads each provider before the plugins that use it. The order of the `plugins` list does not matter for services. A plugin does not load in these cases:

- No plugin provides a service that it uses.
- The provider of a service that it uses did not load.
- The `uses` of some plugins form a cycle.

Two services belong to yuke. No plugin can provide them, and a plugin must not list them in `uses`:

| Service | Value |
|---|---|
| `sessions` | Session creation, queries, and handles. A terminal part has them too, but only a server part can call `notifyModel` of a handle. |
| `catalog` | Provider and model queries. |

The terminal part of the bundled `chat` plugin provides the `chat` service. A consumer of `chat` needs a `uses` entry in its `tui` part.

## Events

`ctx.addListener(event, listener)` observes a host fact and returns a remover. The plugin signal also removes the listener.

A server part hears every session. A terminal part hears the sessions that its terminal opened, and the sessions that work for them, such as subagents.

| Event | Data |
|---|---|
| `session.opened` | `sessionId`, `parent`, `state`, `jobs`, and `interactions` |
| `session.update` | `sessionId` and `update` |
| `session.closed` | `sessionId` |
| `notice` | `level`, `source`, `text`, and `sessionId` |
| `catalog.changed` | No data. A login, a logout, or a credential changed the ready providers. |
| `theme.changed` | Theme `name` and terminal `background`. Only a terminal part gets it. |

A `session.opened` listener first receives the sessions that are already open. A `session.update` has a `kind`, such as `state`.

<<< @/snippets/plugins/events.ts

The host does not await listeners. A throw sends a notice, and the listener stays. Use an [engine hook](engine.md#engine-hooks) when work must block an action.

## Find the API

The installer puts the public API of your release in `~/.local/lib/yuke`:

| Path | Content |
|---|---|
| `modules/*.ts` | `yuke:plugins` (`ServerContext`, `TuiContext`, `SessionContext`, `SessionHooks`, `HostEvents`, `Sessions`), `yuke:tools`, and `yuke:protocol`. |
| `types/*.d.ts` | The host modules: `yuke:tui`, `yuke:chat`, `yuke:ai`, `yuke:transcript`, `yuke:fs`, `yuke:net`, `yuke:process`, and `yuke:test`. |
| `protocol/bindings/` | The TypeScript types of the RPC protocol. See [Embed with RPC](rpc.md) for the reference. |
| `tsconfig.json` | The configuration that maps each `yuke:*` import to these files. |

The doc comments in these files describe each member. Do not import `yuke:internal/*`.

## Test and debug

Check the types with `tsc -p ~/.config/yuke/tsconfig.json`. Use your actual profile path if it differs. See [Your first plugin](first-plugin.md) for the TypeScript version.

For behavior tests, run `yuke test` on `*.test.ts` files that use `yuke:test`:

```sh
yuke test [PATHS]...
```

`PATHS` are test files or folders. A folder gives each `*.test.ts` file below it. Without `PATHS`, yuke searches the current folder. A path to a file that is not a `*.test.ts` file is an error. The command fails when it finds no `*.test.ts` file, and when a test fails.

A test uses an isolated app and a fake model, and needs no provider credentials. `types/test.d.ts` has the test API.

`createHost` loads only the plugins that the test names. Give it a frame from `createFrame`, and the terminal part of each plugin runs on that frame. Without a frame, only the server parts run, as in `yuke --rpc`. A bundled plugin of yuke, such as the chat, loads by its name:

<<< @/tests/bar.test.ts

A test can also give the exports of the parts: `plugins: [{ name: "notes", server, tui }]` with `import * as server from "./server.ts"`.

Create the frame before the host, so that the host closes first. A frame test draws into a grid of cells with the default theme and no real terminal: start a TUI session to check the look in your terminal.

Console output becomes a `notice` from the source `console`. The TUI shows it as a notice. An RPC client gets the output of a server part in a `notice` JSON-RPC notification. CLI startup errors go to stderr.

## Reload

`/reload` reads the configuration, the providers, and the plugin files again:

1. It waits until no turn runs. A notice tells the wait, and you can go on to type and work.
2. The new server parts load, and the open sessions use them from their next turn on.
3. The new terminal parts load. The old ones draw until the new ones are ready, so the draft in the composer stays.

`/reload tui` loads only the terminal parts again. It does not wait for the running turns, so use it while you work on a view, also during a turn. It reads the files of the plugins that already run. For a change of `config.json`, use `/reload`. A terminal reload waits up to 5 seconds for a send, a recall, or an image paste. If the server does not answer in time, yuke keeps the message in the draft. Check the session before you send it again. If the paste does not finish, paste the image again.

`/reload` starts new JavaScript engines for both parts, so module state resets and plugin jobs stop. `/reload tui` starts a new one only for the terminal parts, so the server parts and their jobs go on. The commands of `exec` in the background go on after each reload. A bad `config.json`, `plugins.lock`, or `providers.json` fails the reload, and yuke keeps the previous plugins and providers.
