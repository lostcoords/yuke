---
description: Embed yuke in your own app over the JSON-RPC protocol on stdio or a Unix socket.
---

# Embed with RPC

`yuke --rpc` serves the yuke protocol on stdin and stdout. Your app starts yuke as a child process, sends `initialize`, and then sends requests and reads updates. Each message is one line of JSON-RPC 2.0. The server ends when its stdin ends.

The messages take conventions of the Agent Client Protocol (ACP): `"jsonrpc": "2.0"`, `noun/verb` methods, and camelCase fields. The protocol is not ACP: for example, it has `session/input` in place of `session/prompt`, and a tool update uses a saved call position rather than a provider call id.

This guide is the reference of the protocol: the transports, the requests, the updates, and their fields. The TypeScript types of the messages are in `~/.local/lib/yuke/protocol/bindings/`. The source of the types and of the bindings is [`crates/protocol`](https://github.com/lostcoords/yuke/tree/main/crates/protocol).

The server parts of the plugins load in this mode, and their terminal parts do not. The TUI of yuke is a client of the same server: it uses the requests and the updates of this guide.

## Transports

| Command | Behavior |
|---|---|
| `yuke --rpc` | Serve the protocol on stdin and stdout. |
| `yuke --rpc --listen unix://PATH` | Serve the clients of a Unix socket, many at a time. The sessions outlive each client. |
| `yuke --rpc --connect unix://PATH` | Join stdin and stdout to the server of a Unix socket. |
| `yuke --connect unix://PATH` | Join the TUI to the server of a Unix socket. See [Use one server in many terminals](use.md#use-one-server-in-many-terminals). |

- In stdio mode, closing stdin shuts down the server. When stdin closes, the server cancels a `profile/reload` that waits for a turn. If a plugin load still blocks requests after 5 seconds, those requests get an error.
- A server on a socket keeps the sessions, turns, and jobs when a client leaves.
- Many clients can use a socket at the same time. The socket has mode 0600, so each process of the user can connect. The server holds `PATH.lock`, so a second server on the path fails.
- SIGINT, SIGTERM, and SIGHUP end the server. Each client gets the updates of the shutdown.
- The end of the input of a client cancels its requests that can wait forever, such as `session/waitForIdle` and a waiting `profile/reload`. Its other requests end, and the client can still read their answers.
- Send one JSON object per line. The server rejects batches and other non-object values with -32600.
- A notice that no client gets goes to stderr. The server drops the session updates and the extension events that no client gets. The store keeps the saved events, and `session/load` sends them again.

## Many clients

Each client chooses what it follows:

- A client subscribes to a session with `session/new`, `session/fork`, or `session/load`, and also to each open session that works for it, such as a subagent. It gets the updates, the notices, and the plugin events of these sessions only.
- `session/unsubscribe` ends the subscription. The session stays open for the other clients. A session that works for another one keeps its updates while the client subscribes to that one. `session/close` closes it for every client, and each subscriber gets a `state` update with `closed` last.
- Two clients of one session both get its updates, and both can send input, answer a question, or stop the turn. The first answer to a question counts.
- A notice or an event of the whole process goes to every client after its `initialize`.
- The requests of one client for one session run in their order. The requests of two clients have no order.

## Messages

- Each connection starts with `initialize`. Its `instanceId` is the id of the server process. A client that reconnects and gets another id talks to a new process, so the turns and jobs of the old process are gone. The client then loads each session again.
- Requests: `initialize`, `session/new`, `session/fork`, `session/load`, `session/events`, `session/unsubscribe`, `session/close`, `session/input`, `session/waitForIdle`, `session/removeInput`, `session/setSettings`, `session/rename`, `session/list`, `session/get`, `session/remove`, `auth/login`, `auth/logout`, `auth/setApiKey`, `login/cancel`, `catalog/list`, `job/stop`, `credential/update`, `interaction/respond`, `extension/serve`, `extension/request`, `mcp/login`, `mcp/completeLogin`, `mcp/logout`, `plugin/list`, `plugin/sync`, `plugin/check`, `plugin/apply`, `plugin/find`, `plugin/add`, `plugin/remove`, `profile/reload`, `blob/put`, `blob/get`.
- Notifications from a client: `session/cancel`, `session/background`, and `request/cancel`. `session/background` moves each tool call of the session that waits for a job, such as a running command, to the background, and the turn goes on.
- `request/cancel { requestId }` stops a request of the client: `extension/request`, `session/waitForIdle`, `auth/login`, `mcp/login`, `job/stop`, `plugin/sync`, `plugin/check`, `plugin/find`, `plugin/add`, or a `profile/reload` that waits. The request still gets an answer: the error -32015, or its result when that came first. A cancel of another request does nothing. A cancelled `job/stop` ends only the wait.
- Notifications from the server: `session/update`, `notice`, `extension/event`, `extension/taken`, `request/cancel`, `catalog/changed`, `profile/reloaded`, `auth/loginFinished`, and `mcp/loginFinished`.
- `catalog/changed` tells that a login, a logout, or a credential changed the ready providers. Ask `catalog/list` again.
- Server requests: `extension/request`. A client answers each one. It answers -32601 for a method or an extension that it does not know. The server numbers its requests from 1, apart from the ids of the client.
- `notice` is text for the user, for the whole process or one session. It is not part of session history.
- `profile/reload` loads the plugins of `config.json` and the providers of `providers.json` again. The open sessions stay open. Their process jobs go on, and their plugin jobs stop. It waits for the running turns and for the turns that follow at once, and a `notice` tells the wait. Each client gets `profile/reloaded` before the answer, and then reads the plugins, the commands, and the models again. It fails for a bad `config.json`, `plugins.lock`, or `providers.json`. A failure keeps the old plugins and providers. A plugin that does not load does not fail it, and a `notice` names it. The next request of an open session can miss the prompt cache when the reload changes its tools.

## Sessions

- A session is open after `session/new`, `session/fork`, or `session/load`, until `session/close` or the shutdown of the server. Many sessions can be open at once. The requests that use a live session need an open session, and `session/load` opens a closed one. A plugin can open a session too. A session that no client subscribes to and no plugin holds closes by itself when it runs no turn: after 30 seconds, or after `sessionIdleMinutes` of `config.json` while a job runs. That close stops its jobs.
- A session of `session/new` is open at once, and the store gets it with its first `session/input`, `blob/put`, `session/rename`, `session/fork`, or `session/new` of a child. Until then `session/list` does not show it, `session/get` gives its row only while it is open, and its close leaves nothing. The idle close after 30 seconds applies too, so a client holds the session or sends to it in that time. A settings change before the save keeps its event number.
- A session row holds the facts of the session (`sessionId`, `model`, `folder`, `title?`, `createdAt`, `updatedAt`, `forkOf?`, `parent?`) and its `state` now: `closed`, `idle`, or `running`. `session/get` gives the row of one session.
- A text message or an explicit rename supplies the title. Initial message text normalizes whitespace and truncates the title to 200 Unicode scalar values. `session/rename { sessionId, title }` changes the title of an open or closed session and answers `{}` without a session update.
- `session/new` can name a `parent`, and each row of the session then holds that `parent`. A `session/list` without `parent` shows only the sessions without a parent. A `session/list` with `parent` shows the children of that session. A `session/remove` removes the children and their children too, and it fails while one of these sessions is open. A fork has no parent. A fork starts with the title `Fork — <source title>` when the source has a title, bounded to 200 Unicode scalar values. A fork without a source title has no title until its first message.
- `session/list` gives the saved sessions in pages, newest event first, of every folder or of one `folder`. A page has 50 rows, or `limit` from 1 to 100. Its `nextCursor` is an opaque text that continues the same list. The pages are no snapshot: a session that moves to the front between two pages comes only in a new list.
- `session/remove` deletes a saved session with its events, pending inputs, and blobs. Its forks stay. It fails for an open session, so a client closes it first with `session/close`. That method stops the turn and the jobs. A removal fails with -32003 while another writer holds the session.
- The settings of a session (model, request settings, folder) do not change during a turn: `session/setSettings` fails while a turn runs or input waits.
- `blob/put { sessionId, data }` decodes the base64 `data` and saves the bytes in the session, and saves the session if it is not saved yet. It answers the blob `{ digest, len }` for a media block of an input. `blob/get { sessionId, blob }` answers the bytes as base64 `{ data }`, also for a closed session. It reads the blob by its digest, and fails with -32007 when the session has no such blob. `session/remove` deletes the blobs.
- `session/load { sessionId, history }` sends the session as updates: an `opened` update, a live `settings` update, the saved events of `history`, a `state` update, an `inputAccepted` for each pending input, a `job` update for each running job, a `background` update when a tool call can move, an `mcpServer` update for each MCP server, an `extensionState` update for each plugin with a state, an `interactionRequested` for each open question, the unsaved work of the running turn, and `loaded`. Then come the live updates of the load time that these do not hold, and the empty answer. A client applies the updates in order. It drops a saved event that it has (by `seq`), an `inputAccepted` that it has (by `inputId`), and an `interactionRequested` that it has (by `interactionId`). The server disconnects a client that falls far behind. On stdin and stdout, that ends the server. On a socket, the client connects and loads again.
- An `opened` update starts each snapshot. The client drops what it knows of the live state of that session, because the updates that follow hold it. `parent` names the session that this one works for. A client gets a snapshot without a request too: for each session that starts to work for one of its sessions. `loaded` ends each snapshot.
- The unsaved work of a running turn is its draft, its running tools, and its last failure, as the same updates that the other clients got: `draftStarted`, one `model` update for the text of each block so far, and `toolStarted`, `toolOutput`, and `toolFinished` for each tool. `toolStarted` has `startedAt`, so a client shows the whole time of the tool. A long tool output holds only its end. A `retryScheduled` holds the rest of the wait in `afterMs`, and a `roundFailed` comes until the next attempt starts.
- `history` is `{ kind: "tail", limit }` for the last `limit` saved events, or `{ kind: "after", after }` for the events after the last event that the client has, for example after a reconnect. A tail of 0 sends no saved event.
- The live `settings` update holds the settings of the session, also when the sent events hold no `settings` event. It has no `seq`. A saved `settings` event after it replaces it.
- `session/events { sessionId, before?, limit }` answers `{ events }`: at most `limit` saved events before the event `before`, or the last ones, in number order. The first event of a page is the `before` of the older page. A page that is empty or that starts at event 1 is the start of the session. The request reads a closed session too, and it does not open it. It sends no update.

## Turns and updates

- `session/input` starts a turn when the session is idle. During a turn, an input joins the turn at its next round. A `state` update tells when a turn runs, and its `startedAt` tells since when. `session/load` starts no turn.
- `session/waitForIdle` answers when the session runs no turn and has handled each input that it accepted before the request, or when it closes. A failed turn counts as handled. The server sets no time limit.
- A `background` update tells whether `session/background` can move a tool call now. Without one, it cannot.
- During a turn, a client can add and remove inputs, cancel the turn, move its waiting tool calls to the background, close the session, and stop jobs with `job/stop`.
- `session/update` carries a saved event with its event number (`seq`), or a live update of a running turn.
- The queue: `inputAccepted` and `inputRemoved` are live updates. A queued input leaves the queue when a saved commit names it in `consumed`, or when `inputRemoved` names it.
- Live model updates belong to a draft and retain native block ids and boundaries. They exclude provider replay state.
- `draftCommitted` carries one `eventNumber` and an array of original draft block ids, in saved block order. Array index `i` maps to block index `i` in that commit. A client replaces the whole draft.
- `draftDiscarded` removes a draft without a confirmed replacement. It never removes saved history.
- `turnUnconfirmed` discards provisional tool state when the turn has no confirmed terminal commit. Reload the journal. Before the next turn, the server ends a turn that the store holds as open, and sends that commit as a saved event.
- Tool updates use `{ eventNumber, blockIndex }` within the enclosing session. The position names the saved call block.
- Saved commits still contain model context data. A visible-history projection is separate from that raw journal.
- After a cancelled or failed turn, the next turn gets a notification from `host:session` after its other inputs.

## Inputs

- An input has a source: `user`, or a `plugin` with a name. The inputs of yuke itself use names that start with `host:`. The `plugin` source of a job report also has the id of its `job`: `{ "kind": "plugin", "name": "host:jobs", "job": "job-1a2b" }`. Other inputs have no `job`.
- An input has a kind: `message` for a text of a person, or `notification` for a notice that no person wrote. A client shows a notification as a notice. The model reads a notification in `<system_notification plugin="name">`.
- An input holds the content that the user saw. It holds model content only when the model reads other blocks.
- A saved commit starts with the model blocks of its consumed inputs. `consumed` gives the id, the source, the kind, and the block count of each input. It gives the content that the user saw only when that content differs.
- The last commit of a turn has an `end`: its `kind` (`completed`, `stopped`, `cancelled`, or `failed`), the fields of that kind, and `durationMs`, the time of the whole turn in milliseconds. `durationMs` is 0 when the time is unknown, such as for the end that the server writes for a turn that was open when the process stopped.

## Questions

A plugin or yuke asks the user with an `interactionRequested` live update: a `questions` request with its `source`. Each question has options, `other` for a typed answer, or both. The client answers all questions at once with `interaction/respond`, or cancels the whole request with `cancelled`. An answer that does not fit its questions, or an unknown id, fails the request. An `interactionClosed` update ends each request: an answer, an abort of the asker, or the close of the session. A run without a client (`yuke -p`) answers each request with no answer.

## Jobs

The background jobs of a session run while the session is open. `session/load` gives the running ones. A `job` update holds the whole job at its start and at its end. `job/stop` waits for the end, and its `job` update comes first. `session/close` stops the jobs of the session. A process job that ends by itself also sends an input from `host:jobs`, after its `job` update. A plugin job sends an input from its plugin only when the plugin ends it with a report. The `source` of each such input has the id of the `job`. The `state` of a job is `running`, `ended`, or `stopped`. Its `kind` is `process` (`command`, `log`, `exitCode`) or `plugin` (`plugin`).

## Credentials and models

- `auth/login { provider }` starts the device login of a provider with a login flow, and answers its `loginId`, `verificationUrl`, and `userCode` at once. A login in progress of the provider ends as `cancelled` first. The client shows the page and the code. The server polls the provider, saves the login in `auth.json`, and sends `auth/loginFinished { loginId, provider, outcome }`: `succeeded`, `cancelled`, or `failed { error }`.
- `login/cancel { loginId }` asks a login in progress to stop, of a provider or of an MCP server. A poll that got the approval still saves the login, so the outcome tells what happened. A client that missed the notification, for example after a reconnect, reads the state with `catalog/list`. No answer and no notification holds a token.
- `auth/logout { provider }` removes what yuke stored for a provider: its login or its API key in `auth.json`, and the token of `credential/update`. A login in progress of the provider ends first, and the removal comes after it. yuke revokes no token at the provider. `yuke logout PROVIDER` changes `auth.json` only: a running server keeps a token of `credential/update`.
- `auth/setApiKey { provider, apiKey }` stores the key in `auth.json` for a provider with an API key variable. The new key replaces the stored key and wins over the variable. Each session takes the key at its next turn.
- `credential/update` gives the server an `accessToken` for a provider with a login flow. An orchestrator can refresh one account and update many servers. The server keeps the token only in memory and never refreshes it. It uses the token from the next model request on, also in a running turn. After the first update, the server never uses the stored login of the provider.
- `catalog/list` gives the providers that are ready now, or every provider with `all: true`. Each provider has its state (`ready` with its credential, `needsApiKey` with the variable, or `needsLogin`) and its models: limits, prices, tool support, input kinds, and the reasoning choices with the reasoning settings that a session sends for each. A provider is ready when its API key variable holds UTF-8 text that is not empty, when it has a stored key, a login, or a pushed token, or when it needs no key. The server does not test the credential. A client asks again after `profile/reload`.

## Plugins

- `plugin/list` gives each plugin of `config.json` with its `source`, its `state` on disk, and its `load`. The `source` is the folder text of a local plugin, or the `{ git, folder?, ref? }` object of a Git plugin. The `state` kind is `local`, `notInstalled`, or `installed` with its `commit`. The `load` kind is `loaded`, `pending` until the next `profile/reload`, or `failed` with its `error`. `ignoresOptions` of `loaded` tells that the server part does not take the options of `config.json`. `failures` has the `name` and the `error` of each plugin that does not load, also of a bundled one. It uses no network.
- `plugin/sync` installs the commits of `plugins.lock` and locks each new Git plugin at the commit of its ref.
- `plugin/check { target }` takes `{ "kind": "all" }` or `{ "kind": "names", "names": [...] }`. It installs each new commit of an installed Git plugin, and answers the `changes` with their `log`. It checks the others, and answers each plugin that it cannot check in `failed` with its `error`. With `all`, a Git plugin that is not installed is in `failed` too.
- `plugin/apply { plugins }` writes the `{ source, commit }` of each plugin into `plugins.lock`. It fails for a plugin that the lock does not have.
- `plugin/find { git }` answers the `plugins` of the default branch of a repository: the `name` and the `folder?` of each `plugin.json`.
- `plugin/add { git, names?, ref? }` adds those plugins to `config.json` by name, installs them, and locks them. It answers each one with its `name` and `commit`. Without `names`, the repository must have one plugin.
- `plugin/remove { name }` removes a plugin from `config.json` and `plugins.lock`.
- Each edit keeps the comments of `config.json`. Git never asks for a password, so a private repository needs a credential helper or an ssh agent. A new commit loads at `profile/reload`.

## Plugin events and requests

- `extension/event` is an event of a plugin, for the whole process or one session. `extension` is the name that the host gives the plugin. The plugin chooses `event` and `data`, and it puts a version in `data` when the shape changes. A client ignores an extension that it does not know. The event is not part of session history, and `session/load` does not send it again. The events and notices of the plugins keep their order, but they have no order against the session updates.
- An `extensionState` update of a session holds the whole state that a plugin shows for it, such as its running subagents. A client replaces its copy. Without `state`, the plugin has no state any more. `session/load` sends it again.

A client asks a plugin:

- `extension/request { sessionId?, extension, request, data }` sends a request to the server part of a plugin, as its terminal part does. With `sessionId`, the part for that open session answers. The result is the JSON value of the plugin. A plugin that does not run or does not know the request gives -32601, and a failure of the plugin gives -32014. The server sets no time limit, and `request/cancel` ends the wait.

A plugin asks a client. A client says first which plugins it serves:

- `extension/serve { extensions, takeover? }` names the plugins whose requests this client answers from now on. One client at a time serves a plugin, and a disconnect frees it. It fails with -32013 for a plugin that another client serves. With `takeover: true`, that client loses the plugin and gets `extension/taken { extensions }`.
- `extension/request { sessionId, extension, request, data }` from the server is a request of a plugin to the client that serves it. The plugin chooses `request` and `data`, and the client chooses the result or the error. When no client serves the plugin, the request fails at once in the plugin. A disconnect fails each request that waits, and no client gets it again. The server sets no time limit. The request has no order against the events, the notices, and the session updates.
- `request/cancel { requestId }` from the server tells the client that the plugin stopped waiting: a cancel of the plugin or the close of its session. The client can stop its work. Its answer is optional, and the server ignores it. An answer and a cancel can cross, so a client ignores a cancel of a request that it answered.

## MCP servers

Each open session runs the servers of the user config and of `.mcp.json` in its folder. An `mcpServer` live update holds the whole state of one server, with its `source` (`user` or `project`). Its `state` has the kind `connecting`, `connected` with its tool count, `failed` with its error, `disabled`, `untrusted`, or `needsLogin` (a remote server that needs an OAuth login). `session/load` gives each server of a session.

A client logs in to a server in the state `needsLogin` with these requests. The login of a server uses the browser of the user and a listener of the server on 127.0.0.1:

- `mcp/login { sessionId, server }` answers `{ loginId, url }` at once. A login in progress of the same server ends as `cancelled` first. The client opens `url`. After the approval, the browser goes to the listener, and the server stores the tokens. A client on another computer, for example over SSH, cannot reach the listener.
- `mcp/completeLogin { loginId, redirectUrl }` finishes the login with the address that the browser ended on, for a client that cannot reach the listener. An address that is not the redirect of this login is an error (`-32602`), and the login goes on to wait.
- `login/cancel` does not stop a login whose redirect came: the server stores the tokens, and the outcome is `succeeded`.
- The server sends `mcp/loginFinished { loginId, sessionId, server, outcome }` when the login ends: `succeeded`, `cancelled`, or `failed { error }`. After a success, the server connects again, and the `mcpServer` updates show `connecting` and then `connected` or `failed`. The close of the session ends its login as `cancelled`.
- `mcp/logout { sessionId, server }` removes the stored login of a remote server. A login in progress of the server ends first, as `cancelled`. A server that had a login stops, and its state is `needsLogin`.

A `loginId` that is not in progress, for example after the end of its login, is the error `-32006`. A server that does not exist in the session, a server that needs no login (for `mcp/login`), and a server that is not remote (for `mcp/logout`) are the error `-32602`. A server whose OAuth metadata does not allow a login, and a stored login that does not read or write, are internal errors with the reason as their text.

Project servers start only after the user confirms them. yuke asks one question from `host:mcp`, with the options "Start" and "Don't start", and keeps a start for that folder and that list of servers. See [MCP servers](mcp.md).

## Shapes

- A union of objects has the tag `kind`, as in `{ "kind": "userText", "text": "hi" }`. Only a union of a text and an object, as the `source` of a plugin, has no tag.
- Each method, field, tag value, and enum value is camelCase. A method is `noun/verb`, as in `session/setSettings`.
- A failure is the kind `failed` with the text `error`.
- An absent field is left out. No value is `null`, apart from the `id` of a response to a message without a readable id, as JSON-RPC asks.
- A flag whose absence means `false` is left out when it is `false`.
- A time is in milliseconds since the Unix epoch, and its name ends in `At` (`createdAt`, `expiresAt`). A duration names its unit (`durationMs`, `afterMs`).

## Errors

A request fails with one of these codes. The `message` is text for a person, and a client does not parse it.

| Code   | Constant                | Meaning                                                                 |
| ------ | ----------------------- | ----------------------------------------------------------------------- |
| -32700 | `PARSE_ERROR`           | The line is no JSON.                                                    |
| -32600 | `INVALID_REQUEST`       | The message is no JSON object, or it has no valid `jsonrpc`, `id`, or `method`. |
| -32601 | `METHOD_NOT_FOUND`      | The server has no such method.                                          |
| -32602 | `INVALID_PARAMS`        | The params do not fit the method, or a value of them cannot work.       |
| -32603 | `INTERNAL_ERROR`        | The server failed.                                                      |
| -32002 | `SESSION_NOT_FOUND`     | The session is not open, or the store has no such session.              |
| -32003 | `SESSION_OWNED`         | Another writer holds the session.                                       |
| -32004 | `JOB_NOT_FOUND`         | The session runs no such job.                                           |
| -32005 | `INTERACTION_NOT_FOUND` | The session has no such open question.                                  |
| -32006 | `LOGIN_NOT_FOUND`       | No such login is in progress.                                           |
| -32007 | `BLOB_NOT_FOUND`        | The session has no blob with this digest.                               |
| -32008 | `SESSION_OPEN`          | The session is open, so it cannot be removed. Close it first.           |
| -32009 | `TURN_ACTIVE`           | A turn runs or input waits. Send the request again after the turn ends. |
| -32010 | `TRY_AGAIN`             | Another call opens or closes the session, or a reload runs. Send the request again after it ends. |
| -32011 | `STOPPING`              | The server shuts down.                                                  |
| -32012 | `NOT_INITIALIZED`       | The connection sent no `initialize` yet.                                |
| -32013 | `EXTENSION_OWNED`       | Another client serves the plugin of `extension/serve`.                  |
| -32014 | `EXTENSION_FAILED`      | The plugin failed to answer an `extension/request`.                     |
| -32015 | `REQUEST_CANCELLED`     | A `request/cancel` of the client stopped the request.                   |

## Compatibility

- A client ignores each field, kind, method, notification, and error code that it does not know.
- The protocol is version 1, and it is pre-release: it can change in any release. Use matching builds for the server and its clients.
- `initialize` gives the version that the server selects. A client that does not speak that version disconnects.
