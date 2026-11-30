//! Show each event of the terminal, newest first, and the background color of the terminal.
//!
//! Run `mise exec -- cargo run -p yuke-term --example events`, and press ctrl+c to quit.

use std::collections::VecDeque;
use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use yuke_term::{Attributes, BACKGROUND_QUERY, Code, Color, Event, Input, Modifiers, Rgb, Screen, Style, Terminal};

/// The events that the example keeps. The screen shows the newest ones that fit.
const KEPT_EVENTS: usize = 500;

fn main() -> io::Result<()> {
    let mut terminal = Terminal::open()?;

    // The reader thread sends each event to the main loop, and last the end of the input if it ends.
    let (send, inputs) = mpsc::channel();
    terminal.start_reader(move |input| {
        // A failed send means that the main loop ended.
        _ = send.send(input);
    })?;

    let mut screen = Screen::new(terminal.size()?);
    let mut background = terminal.background();
    let mut log = VecDeque::new();
    let mut out = Vec::new();

    loop {
        // The crate sends no resize event yet, so each frame reads the size.
        let size = terminal.size()?;
        if size != screen.size() {
            screen.resize(size);
        }

        draw(&mut screen, background, &log);
        out.clear();
        screen.render(&mut out);
        terminal.write_all(&out)?;

        // The timeout gives a frame at least each 100 ms, so a resize shows soon.
        let event = match inputs.recv_timeout(Duration::from_millis(100)) {
            Ok(Input::Event(event)) => event,
            Ok(Input::Ended(error)) => return Err(error),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };

        match &event {
            Event::Key(key) if key.code == Code::Char('c') && key.modifiers.contains(Modifiers::CTRL) => break,
            // The colors of the terminal changed, so ask for the new background.
            Event::SchemeChanged => terminal.write_all(BACKGROUND_QUERY)?,
            Event::Background(color) => background = Some(*color),
            _ => {}
        }

        log.push_front(format!("{event:?}"));
        log.truncate(KEPT_EVENTS);
    }

    // The drop of the terminal stops the reader and gives the device back to the shell.
    Ok(())
}

/// Draw a header, the background color, and the events below them.
fn draw(screen: &mut Screen, background: Option<Rgb>, log: &VecDeque<String>) {
    let size = screen.size();
    let everywhere = 0..size.columns;
    screen.clear();

    // The header: a bar with the name on the left and the quit key on the right.
    let bar = Style {
        attributes: Attributes::BOLD | Attributes::REVERSE,
        ..Style::default()
    };
    screen.fill(0, 0, size.columns, 1, bar);
    screen.text(1, 0, "yuke-term events", bar, everywhere.clone());
    let hint = "ctrl+c quits";
    let hint_column = i32::from(size.columns) - 1 - i32::try_from(hint.len()).unwrap_or(0);
    screen.text(hint_column, 0, hint, bar, everywhere.clone());

    // The background color, with a swatch in that color.
    let dim = Style {
        attributes: Attributes::DIM,
        ..Style::default()
    };
    match background {
        Some(color) => {
            let Rgb { red, green, blue } = color;
            let label = format!("background #{red:02x}{green:02x}{blue:02x}");
            let after = screen.text(1, 1, &label, Style::default(), everywhere.clone());
            let swatch = Style {
                bg: Color::Rgb(color),
                ..Style::default()
            };
            let swatch_column = u16::try_from(after + 2).unwrap_or(u16::MAX);
            screen.fill(swatch_column, 1, 4, 1, swatch);
        }
        None => {
            screen.text(1, 1, "background unknown", dim, everywhere);
        }
    }

    // The events from the fourth row down: the newest in the default style, the older ones dim. The clip keeps a
    // margin of one column on each side.
    let inside = 1..size.columns.saturating_sub(1);
    if log.is_empty() {
        screen.text(1, 3, "Press a key, move the mouse, or paste text.", dim, inside);
        return;
    }
    for (row, line) in (3..i32::from(size.rows)).zip(log) {
        let style = if row == 3 { Style::default() } else { dim };
        screen.text(1, row, line, style, inside.clone());
    }
}
