# TUI

The real `yuke` binary in a pseudo-terminal, with its own XDG folders and the real `HOME`.

## Drive

```sh
mise exec -- cargo build -p yuke
python3 -I .agents/skills/verify-yuke/scripts/tui.py --cwd <folder> --size 100x20 --keys "3:ctrl+c,0.2:ctrl+c"
```

`--keys` is a comma-separated list of `WAIT:KEY` steps. The driver reads the output for `WAIT` seconds, then sends `KEY`.
The last key must quit. Keys: `enter`, `esc`, `tab`, `ctrl+c`, `ctrl+k`. Any other key sends its text, so `1:/new`
types `/new` in one step. A text cannot hold a comma. A chord is two steps: `1:ctrl+k,0.2:n`. A quit is the chord
`ctrl+c,0.2:ctrl+c`.

The driver prints the screen before the last key as JSON `rows`: the quit draws a blank frame, so a screen after it shows
nothing. Run it from a folder outside the workspace, such as `/tmp`, so `python3 -I` loads nothing of the tree.

| Option | Effect |
|---|---|
| `--binary PATH` | The binary to run. The default is `target/debug/yuke`. |
| `--cwd PATH` | The start folder. The default is the workspace. |
| `--size COLUMNSxROWS` | The terminal size. The default is `100x20`. |
| `--screens` | Also print `screens`: the screen before each step. The last entry is the same as `rows`. |
| `--env KEY=VALUE` | Set a variable of the child. The driver removes `TERM_PROGRAM` and `YUKE_APPNAME` of the caller, so set them here. The XDG folders stay those of the driver. |
| `--config '{"plugins": [...]}'` | Write `config.json` into the empty profile. |
| `--provider` | Serve a stub provider on `127.0.0.1`, add it as `stub` with the model `small`, and save `stub/small` as the choice of a new session. The output adds `requests` (the paths of the model requests) and `sessions` (the title, the folder, and the count of events of each stored session), also with `--state`. |
| `--reply-seconds N` | The stub waits `N` seconds before the end of each reply, so a turn runs that long. |
| `--state DIR` | Keep the profile in `DIR` after the run, so a later run sees its sessions. A kept profile also keeps its `config.json` and `providers.json`, so use a new `DIR` for each journey. Without it, the driver removes the profile. |
| `--limit N` | The seconds to wait for the exit after the last key. Then the driver sends SIGTERM, then SIGKILL, and fails. |

The stub answers each `POST` with one Anthropic text stream, `Hello from the stub.`, the same events as `canned_reply` in
`crates/ai/src/testing.rs`. It needs no credential, and it reaches no real provider.

## Expect

- The run with the defaults ends by itself, and the driver removes its state folder.
- The last row is the status bar. Its left side shows the folder of the pane: `--cwd` with the home folder as `~`, for
  example `~/Work/yuke-rs`.
- The isolated profile has no provider, so the bar shows no model item, and the header says `Type /login to connect a
  provider`.
- An empty pane shows the header at its top left: the icon of 12 x 4 sextant cells (first row ` 🬂🬀🬋🬱  🬵🬋🬁🬂`), and beside
  it `yuke <version>`, `<model> <level> · <folder>` (the model only with a ready provider), and `Type / for commands`.
- `--env TERM_PROGRAM=Apple_Terminal` shows the three lines and no icon.

## Journeys

`/new`, with `--provider --screens --size 120x30`:

1. `3:hi,0.3:enter,3:/new,0.5:enter,1.5:again,0.3:enter,3:ctrl+c,0.2:ctrl+c`: the reply shows, then the header after
   `/new`, then only `again` and its reply. `sessions` holds two sessions, `hi` and `again`, with 4 events each.
2. With `--reply-seconds 20`: `3:hi,0.3:enter,2:/quit,0.5:enter,1:ctrl+c,1:/quit,0.5:enter,1:enter`. The quit asks
   `Stop everything and quit?` with `1 turn is running.` and the keys `enter: stop and quit · esc: stay`. `ctrl+c`
   stays, and the turn goes on. The second `/quit` asks again, and `enter` quits.
3. The folder of the session that `/new` leaves. Two runs with one `--state`: the first in folder `a` sends `in a`. The
   second starts in folder `b`:
   `3:/sessions,0.5:enter,1:tab,1:enter,2:/new,0.5:enter,1.5:in b,0.3:enter,3:ctrl+c,0.2:ctrl+c`. The header and the bar show `a` after `/new`, and both sessions have the folder `a`. On macOS, a folder below `/tmp`
   shows as `/private/tmp/...`, because `/tmp` is a link.
4. A split: `3:hi,0.3:enter,3:ctrl+k,0.2:v,1:there,0.3:enter,3:/new,0.5:enter,1.5:ctrl+c,0.2:ctrl+c`. The left pane
   keeps `hi`, the right pane shows the header.

A root of the start, with `--provider --size 120x30`. The chat opens its root at the start, and the store gets it with
its first message:

5. `4:ctrl+c,0.2:ctrl+c`: `sessions` is empty.
6. `4:hi,0.3:enter,3:/new,0.5:enter,2:ctrl+c,0.2:ctrl+c`: `sessions` holds only `hi`. The root that `/new` opened
   leaves nothing.
7. `4:/mcp,0.5:enter,1.5:ctrl+c,0.2:ctrl+c`: the notice says `The session has no MCP servers`, the header shows
   `small default`, and `sessions` is empty.

### Model catalog refresh

With empty profile folders, run the binary through the same driver:

```sh
mise exec -- python3 -I .agents/skills/verify-yuke/scripts/tui.py --cwd /tmp --screens --size 120x30 --keys "4:/model refresh,0.3:enter,1.5:ctrl+c,0.2:ctrl+c"
```

Expect `Model catalog refreshed` before the quit. This journey uses the public catalog endpoint and sends no model request.
The RPC catalog tests use loopback replies to cover account discovery, cache fallback, and the failure cases.

## Limits

- The screen model knows cursor moves and text. It skips styles, so a check of a color needs a frame test.
- Each character takes one cell. A wide character shifts the rest of its row.
- The stub sends text only. A tool call, a reasoning block, or a provider error needs a frame test or a Rust test.
