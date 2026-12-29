---
name: yuke
description: Configures and extends the yuke coding agent. Use when the user wants to write or fix a yuke plugin, command, key binding, status item, theme, model tool, or engine hook; edit config.json, providers.json, or mcp.json; connect a provider; find out how to use the yuke TUI or its command line; or find out why a yuke change does not load.
---

# yuke

## Docs and API

The installed release keeps its guides and its API in `~/.local/lib/yuke/`. They match the installed binary, so read them and not the web.

- `docs/guide/index.md` lists the guides. Read the guide of the task before you edit a file.
- `docs/guide/use.md` lists the slash commands and the default keys of the TUI, and tells how to use one server in many terminals (`--connect`). `docs/guide/cli.md` lists each command and flag of `yuke`.
- `docs/guide/first-plugin.md` has a complete plugin: the manifest, the `config.json` entry, and the step "Check the types".
- `docs/guide/plugins.md` tells what goes in the server part and in the terminal part of a plugin (section "The two parts"), how they talk, and the `plugin.json` reference (section "Plugin manifest"). It also has the bundled plugins with their options and commands, and the rules of services.
- `docs/guide/tools.md` lists the built-in model tools. `docs/guide/instructions.md` has the rules of `AGENTS.md` and of skills.
- `modules/plugins.ts`, `modules/tools.ts`, and `types/*.d.ts` hold the exact API with doc comments. Search them for each name before you use it. The section "Find the API" of `docs/guide/plugins.md` tells which file holds which `yuke:*` module.
- `docs/guide/rpc.md` is the reference of `yuke --rpc`, and `protocol/bindings/` holds its TypeScript types.
- A guide line such as `<<< @/snippets/engine/approve.ts` includes the file `docs/snippets/engine/approve.ts`.

## Profile

The profile is `$XDG_CONFIG_HOME/$YUKE_APPNAME`, by default `~/.config/yuke`. `docs/guide/config.md` lists its files and the other folders. `auth.json` in the data folder holds the credentials. The data folder of a plugin is `plugins/<name>/` in the data folder: `ctx.dataDir`.

## Workflow

1. Edit `config.json`, or a plugin folder that `config.json` lists.
2. Run `tsc -p ~/.config/yuke/tsconfig.json`. Use TypeScript 7.0.2 or later: the section "Get `tsc`" of `docs/guide/first-plugin.md` tells how to get it. For a JavaScript plugin, do the step "Check the types" of that guide first.
3. To test behavior, write a `*.test.ts` file with `yuke:test` and run `yuke test PATH`. It uses a fake model and needs no credentials. Without `PATH`, it searches the current folder, and it fails when it finds no `*.test.ts` file.
4. Tell the user to type `/reload` in yuke. It waits for the running turns. After a change of a terminal part alone, `/reload tui` is enough. A plugin that does not load does not stop the others, and a notice reads "Plugin NAME did not load: REASON". A bad `config.json`, `plugins.lock`, or `providers.json` fails the reload and keeps the previous plugins and providers. After an edit of a Git plugin entry, run `yuke plugin sync`, because yuke downloads no plugin at startup.

## Rules

- Name each part in `plugin.json`: `"sh.yuke": { "server": "./server.ts", "tui": "./tui.ts" }`. Leave out a part that the plugin does not need.
- Add model tools and engine hooks in the `session` export of the server part. Add UI in the `apply` export of the terminal part, with `ctx.tui`. yuke loads the terminal part only in the TUI.
- Put the work on files, logins, and programs in the server part, and ask for it with `ctx.server.request`. The parts share no variable, and all data between them is JSON.
- Use only the public `yuke:*` modules. Do not import `yuke:internal/*`, and do not reach a missing name through a cast or `any`.
- Pass `ctx.signal` or `s.signal` to async work. Return a cleanup function for work that the host does not own.
- Do not print `auth.json`, the header values of `providers.json`, or an API key.
- Do not edit `~/.local/lib/yuke/`. The installer replaces it at each update, and `yuke update` runs the installer. Keep the `extends` path of the profile `tsconfig.json`.

## Names

Use these names. An older name fails the type check.

- A plugin has the parts `server` and `tui`. The fields `entry`, `uses`, and `provides` of `sh.yuke` are gone: each part object holds them. The contexts are `ServerContext`, `TuiContext`, and `SessionContext`, and the terminal is `ctx.tui`, not `ctx.get("tui")`.
- `notifyModel` and the module `yuke:ai` work only in a server part. `SessionHandle.respond` returns a promise.
- A session folder is `folder`, not `cwd`: `s.folder`, `context.folder`, `tui.startup.folder`, the `folder` option of `yuke:fs`, and the `folder` field of the protocol. The exceptions keep the name `cwd`: `Command` of `yuke:process` (as in Deno) and a server entry of `mcp.json`.
- A session id is `sessionId`: `s.sessionId`, `tui.startup.sessionId`, and the events of `ctx.addListener`.
- The TUI has one main view: `tui.setMain((mount, saved) => view)` makes it, and `View.snapshot()` gives `saved` after a reload. The chat shows one session tree: `chat.sessionId()` gives the shown session, and `chat.addChildLabel` labels a child session.
- `SessionHandle.cancelTurn()` cancels a turn. `tui.prompt(options)` asks for a line of text. `tui.confirm(options)` asks a yes or no question.
- A registration returns a remover: `tui.status.set(id, entry)`, `tui.styles.setTheme(name)`, and the `set*` methods of a text extension. There is no `status.delete`: call the remover. `TextExtension.close()` removes a whole extension.
- `DisplayBlock` is in `yuke:protocol`. `yuke:chat` holds `ChatService` and the chat building blocks: `ChatSession`, `ChatComposer`, `ChatQuestions`, `ChatCompletions`, `ChatWorking`, `ChatDocument`, `slashCompletions`, and `composerRows`.
- `ConnectionError` takes `(message, details)`, as `FileSystemError` does: `new ConnectionError("text", { code: "ENOENT" })`.
- `yuke:test` has `folder()`: the scratch folder of one test.
- `createHost({ frame, plugins })` runs the terminal part of each plugin on the frame of `createFrame`. Without `frame`, only the server parts run. A plugin under test is `{ folder }`, or `{ name, server, tui }` with the exports of each part. A bundled plugin loads as `{ bundled: "chat" }`. Do not write a fake terminal or a fake chat service.
- The keys of `providers.json` are camelCase, such as `apiKeyEnv`, `baseUrl`, and `reasoningLevels`. The values of an enum stay snake_case, such as `openai_chat`. A repeated provider or model id applies in file order, and the last wins. `apiKeyEnv` is an error on `openai-codex` and `xai-grok`.
- A plugin name is one folder name: not empty, not `.` or `..`, and with no `/` or `\`. It is the name in `plugin.json`.
- A skill name is any text that is not empty, and its `description` is required with at most 1024 characters. A skill with a bad front matter is skipped with a warning.
- An `mcp.json` entry has `command` for a stdio server, or `url` and `headers` for a remote server over Streamable HTTP. `${NAME}` expands in the URL and the header values. A remote server that needs an OAuth login has the state `needsLogin`: log in with `/mcp`. An `oauth` field with `clientId` and `callbackPort` is optional.
- The terminal user interface is the TUI. A `message` is what a user sends. A `notice` is what a user reads.
