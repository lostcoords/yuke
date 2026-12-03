# kvik-term

The terminal layer of kvik, a JavaScript runtime for CLIs and TUIs. It puts the terminal in raw mode, reads input as events, and draws a
cell grid that diffs frames. It uses no terminal library. It runs on Unix only.

## How it works

```text
terminal ──► reader thread ──► Event ──► your code ──► Screen ──► render() ──► bytes ──► write_all() ──► terminal
```

1. `Terminal::open` sets raw mode, turns on the modes, and probes the terminal until it answers, for at most 1 s.
2. `Terminal::start_reader` starts a thread. The thread parses the input and calls your callback with each `Input`: an
   `Event`, and last `Ended` if the input ends.
3. Your code draws the next frame into a `Screen`.
4. `Screen::render` gives the bytes that change the shown frame into the next frame.
5. You write the bytes to the terminal, with `Terminal::write_all` or with the handle of `Terminal::writer`.
6. The drop of the `Terminal` stops the reader and gives the device back to the shell.

## Usage

```rust,no_run
use std::sync::mpsc;
use kvik_term::{Screen, Style, Terminal};

let mut terminal = Terminal::open()?;
let (send, inputs) = mpsc::channel();
terminal.start_reader(move |input| _ = send.send(input))?;

let mut screen = Screen::new(terminal.size()?.cells);
let mut out = Vec::new();
screen.text(0, 0, "Press a key", Style::default(), 0..u16::MAX);
screen.render(&mut out);
terminal.write_all(&out)?;

inputs.recv()?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

Two full programs show the crate:

- `examples/events.rs` shows each event of the terminal and its background color.
- `examples/screen.rs` draws colors, attributes, wide text, a clip that the arrow keys move, the cursor shapes, the
  window title, and a kitty image.

```sh
mise exec -- cargo run -p kvik-term --example events
mise exec -- cargo run -p kvik-term --example screen
```
