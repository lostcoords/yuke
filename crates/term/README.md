# yuke-term

The terminal layer of the yuke coding agent. It puts the terminal in raw mode, reads input as events, and draws a
cell grid that writes only its changes. It uses no terminal library. It runs on Unix only.

## How it works

The life of a terminal:

```text
open() ──► start_reader() ──► event loop ──► stop_reader() ──► drop
  │                                                             │
  raw mode, alternate screen,                    modes off, settings back
  probe (100 ms max)
```

The path of the bytes:

```text
            keys, mouse, paste                    escape bytes
terminal ─────────────────────► reader thread    ┌──────────────► terminal
                                     │           │
                                  Parser         │ writer()
                                     │           │
                                   Event         │
                                     ▼           │
                                 your code ──► Screen ──► render()
```

1. `Terminal::open` sets raw mode, turns on the modes, and probes the terminal.
2. `Terminal::start_reader` starts a thread. The thread parses the input and calls your callback with each `Event`.
3. Your code draws the next frame into a `Screen`.
4. `Screen::render` gives the bytes that change the shown frame into the next frame.
5. You write the bytes to the terminal, with `Terminal::write_all` or with the handle of `Terminal::writer`.
6. The drop of the `Terminal` stops the reader and gives the device back to the shell.

## Usage

```rust,no_run
use std::sync::mpsc;
use yuke_term::{Screen, Style, Terminal};

let mut terminal = Terminal::open()?;
let (send, events) = mpsc::channel();
terminal.start_reader(move |event| _ = send.send(event), || {})?;

let mut screen = Screen::new(terminal.size()?);
let mut out = Vec::new();
screen.text(0, 0, "Press a key", Style::default(), 0, u16::MAX);
screen.render(&mut out);
terminal.write_all(&out)?;

let event = events.recv()?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

For a full program, see `examples/events.rs`:

```sh
mise exec -- cargo run -p yuke-term --example events
```
