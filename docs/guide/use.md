---
description: Send messages, complete files and commands, and use the default slash commands and keys of the yuke TUI.
---

# Use the TUI

Run `yuke` in a project folder to start the TUI. The screen has three parts:

- The transcript shows the session: your messages, the answers, and the tool calls.
- The composer is the text field below the transcript. You type there.
- The status bar in the last row shows the folder, the model with its reasoning level, the token share of the last answer, and the number of running commands. While you type a key sequence, it shows the keys so far.

A notice appears in the top right corner. `/messages` shows the last notices.

To start, a model must be ready. See [Quick start](get-started.md#connect-a-model). For the flags of the `yuke` command, see [Command line](cli.md).

## Send a message

Type in the composer and press `enter`. The model answers in the transcript.

- `shift+enter`, `alt+enter`, or `ctrl+j` adds a new line.
- A paste of more than 300 characters shows as a label, such as `[Pasted text · 1200 chars]`. yuke sends the whole text.
- `ctrl+v` puts the image of the clipboard in the message. The composer shows `[image 1]`. yuke scales the image before it stores the image. If the session of an image in the draft is gone, yuke drops the image and shows a notice; the text stays in the draft.
- With a saved model choice, the chat opens its session at the start and after `/new`, so the MCP servers start and `/mcp` works before the first message. yuke saves the session at its first message, so a session without a message leaves nothing.
- If yuke has no saved model choice, it asks for a model and a reasoning level at the first message. It saves the choice for new sessions.

You can send a message while the model works. The message waits, and it joins the turn at its next round. While a message waits, `up` takes it back into the composer, so you can edit it.

## Send an old message again

With an empty composer, press `up` to show an older message of yours. Press `up` again for an older one, and `down` for a newer one. After the newest message, `down` shows the empty composer. Edit the text, and press `enter` to send it again.

## Mention a file with `@`

Type `@` at the start of the draft or after a space. A list shows the files and folders that match the text after `@`.

- `up` and `down` select an item.
- `tab` or `enter` writes the path in the draft. For a file, yuke adds a space. For a folder, the list goes on into the folder.
- `esc` hides the list.

A path with whitespace goes in double quotes. The draft keeps the path as plain text. The model reads the file with its tools.

In a Git folder, the list holds the tracked files and the untracked files that no ignore rule takes. In another folder, the list holds the files below it. It skips hidden entries, `node_modules`, and `target`. The list shows at most 50 items.

To mention a file in another folder, start the path with `./`, `../`, `~/`, or `/`: for example `@../other-repo/` or `@~/notes/`. The list then shows the entries of that folder. To show hidden entries, type a `.` after the last `/`.

## Run a slash command

Type `/` at the start of the draft. A list shows the commands that match. `up` and `down` select a command. `tab` writes its word, and `enter` runs it.

Some commands take text after the word, such as `/login anthropic`. A draft that starts with `/` and names no command stays a message.

| Command | What it does |
|---|---|
| `/login [PROVIDER]` | Connect a provider. For an API key, paste the key. For an account, open the page that yuke shows and confirm the code. In that dialog, `o` opens the page, `c` copies the code, and `u` copies the URL. |
| `/logout [PROVIDER]` | Remove the API key or the login that yuke stored for a provider. A key in an environment variable stays: unset the variable. |
| `/mcp [SERVER \| logout SERVER]` | List the MCP servers of the session with their states. Choose a server that needs a login to open its dialog. `/mcp SERVER` picks a server by name, and `/mcp logout SERVER` removes its stored login. See [MCP servers](mcp.md#oauth-login). |
| `/model` | Choose the model and the reasoning level of the session. It fails while a turn runs or a message waits. |
| `/new`, `/clear` | Start a new session. The old session closes, and `/sessions` finds it. See [Switch sessions](#switch-sessions). |
| `/rename` | Rename the session in a dialog. |
| `/sessions` | Show the recent sessions of this folder, and switch to one of them. `tab` switches between this folder and every folder. Type to filter. |
| `/plugins` | Manage your plugins. See [Plugins](plugins.md#install-plugins). |
| `/themes` | Choose a theme. The arrow keys show a theme, `enter` keeps it, and `esc` goes back. See [Themes](themes.md). |
| `/messages` | Show the last notices, newest first. |
| `/reload [tui]` | Read the configuration, the providers, and the plugins again. It waits for the running turns, and your draft stays. `/reload tui` loads only the terminal parts of the plugins, also during a turn. See [Reload](plugins.md#reload). |
| `/quit` | Quit yuke. |

A plugin can add more commands. See [TUI plugin API](ui.md#commands).

## Stop work

- `ctrl+c` clears the draft, or does what `esc` does. With nothing to do, a second `ctrl+c` within one second quits.
- `esc` drops the selection in the transcript. Without a selection, it stops the turn.
- `ctrl+b` moves the tool calls that wait for a command, such as a running `exec`, to the background. The turn goes on.

The working row above the composer shows the key that stops the turn, as `esc to interrupt`. After a tool call has waited for two seconds, it shows `ctrl+b to background` too. A stop keeps the session: send the next message to go on.

## Answer a question

A plugin or a hook can ask you a question. For example, an [approval hook](engine.md#approve-a-tool-call) asks before it lets a tool run. The question replaces the composer.

- `up` and `down` select an option.
- `space` ticks an option, when the question takes more than one.
- `enter` goes to the next question, or sends the answers.
- `left` or `shift+tab` goes back.
- `esc` or `ctrl+c` cancels the question.

## Read the transcript

- `pageup` and `pagedown` scroll one page, and `ctrl+home` and `ctrl+end` go to the top and the bottom. The mouse wheel scrolls too.
- `ctrl+o` opens or folds the tool calls.
- Drag the mouse to select text. yuke copies the selection when you release the button.

## Continue a session

yuke saves each session. Start yuke with `-c` to continue the newest session of the folder, or with `-r ID` to continue a session by its ID. See [Command line](cli.md). In the TUI, `/sessions` shows a saved session.

When you quit, yuke prints `To resume this session, run: yuke -r ID`.

## Switch sessions

The TUI shows one session and the sessions that work for it, such as subagents. A session of a subagent shows read-only: `esc` goes back, and a question of the main session still shows in place of the composer.

`/new` and a choice in `/sessions` close the old session, so its commands and subagents stop. With `--connect`, `/quit` disconnects without a prompt. Otherwise, if a turn or job is running, yuke asks first: `enter` stops the work and switches, and `esc` stays. The draft clears.

To work on more sessions at the same time, run yuke in more terminals, for example in tmux.

## Use one server in many terminals

By default, `yuke` stops its server when the terminal exits. To keep a turn running after you disconnect, start a separate server:

```sh
yuke --rpc --listen unix://$HOME/.yuke.sock &
yuke --connect unix://$HOME/.yuke.sock
```

To follow the same session in another terminal, run `yuke --connect unix://$HOME/.yuke.sock -c` in the same folder. `-c` selects the most recent session in that folder. Both terminals can send messages. If a turn is running, the second terminal shows the answer and tool output so far.

`/quit` disconnects. If the session has messages, yuke prints a command to resume it. `/new` and `/sessions` switch sessions without stopping the previous turn. `ctrl+c` stops a running turn.

The server runs tools and sends model requests with its own environment. Each terminal loads its own UI plugins. Use the same profile and yuke version on both sides. After an update, restart the server. `/reload` reloads plugins on the server and in all connected terminals.

If another client closes the session, a notice appears above the composer. Sending a message reopens a saved session or starts a new one if the old session was empty.

If the server stops or a terminal falls too far behind, the terminal exits and prints any unsaved draft text. Copy that text before restarting. Check the session before resending: the server might have received the last message.

The socket accepts connections only from the same user on the same computer.

## Quit

Press `ctrl+c` two times within one second, or type `/quit`. A `ctrl+c` that has other work to do does not count: it clears the draft, closes a dialog, drops the selection, goes back to the main session, or stops the turn.

With `--connect`, `/quit` disconnects without a prompt. Otherwise, if a turn or job is running, yuke asks "Stop everything and quit?". `enter` stops the work and quits. `esc` or `ctrl+c` stays.

`ctrl+z` suspends yuke to the shell.

### When a plugin hangs

A plugin with a loop that never ends does not lock you in:

- `ctrl+c` stops a loop in the terminal part of a plugin after two seconds, and the keys work again.
- A quit works while the server part of a plugin loops.
- The cleanup of a plugin has five seconds. Then yuke quits without it, and it prints the name of the plugin.

## Keys

This list holds the default keys of yuke. A plugin can add more. See [TUI plugin API](ui.md#keys).

### Chat

| Key | Action |
|---|---|
| `enter` | Send the message. |
| `shift+enter`, `alt+enter`, `ctrl+j` | Add a new line. |
| `up`, `down` | Show an older or a newer message of yours, or take back a waiting message. |
| `ctrl+v` | Put the image of the clipboard in the message. |
| `ctrl+c` | Clear the draft, or do what `esc` does. With nothing to do, a second `ctrl+c` quits. |
| `esc` | Drop the selection, go back to the main session, or stop the turn. |
| `ctrl+b` | Move the waiting tool calls to the background. |
| `ctrl+o` | Open or fold the tool calls. |
| `pageup`, `pagedown` | Scroll one page. |
| `ctrl+home`, `ctrl+end` | Scroll to the top or to the bottom. |
| `ctrl+k m` | Choose the model (`/model`). |
| `ctrl+k n` | Start a new session (`/new`). |

### Everywhere

| Key | Action |
|---|---|
| `ctrl+c ctrl+c` | Quit. |
| `ctrl+z` | Suspend yuke to the shell. |
| `ctrl+l` | Dismiss the notices on screen. |
| `esc`, `ctrl+c` | Close the dialog on top. |

### Text field

The composer and each text field of a dialog take these keys:

| Key | Action |
|---|---|
| `left`, `right`, `up`, `down`, `home`, `end` | Move the caret. `ctrl+a` and `ctrl+e` go to the start and the end of the line. With an empty composer, `up` and `down` work on the old messages first. |
| `alt+b`, `alt+f`, `ctrl+left`, `ctrl+right` | Move by one word. |
| `shift` with a move key | Select text. |
| `backspace`, `delete` | Delete a character, or the selection. |
| `ctrl+w`, `alt+backspace` | Delete the word before the caret. |
| `alt+d` | Delete the word after the caret. |
| `ctrl+u` | Delete to the start of the line. |

### Lists and dialogs

| Key | Action |
|---|---|
| `up`, `down` | Select an item. |
| `enter` | Choose the selected item. |
| `esc` | Close the list. |
| `tab` | In the composer list, write the selected item. In `/sessions`, switch the folder scope. |

For the keys of the `/plugins` dashboard, see [Plugins](plugins.md#install-plugins).
