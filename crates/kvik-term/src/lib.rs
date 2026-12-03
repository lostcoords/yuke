//! The terminal of kvik, with no terminal library. [`Terminal`] puts the device in raw mode on the alternate screen
//! and probes it. Its reader thread parses the bytes into [`Event`]s. [`Screen`] is a cell grid whose render writes
//! the changed cells, and every cell after a resize or a repaint. [`graphemes`] gives the width rule of the grid to a
//! measure of text. [`kitty`] encodes the commands of a kitty image, and [`Screen::image`] writes its placeholder cells.

mod event;
pub mod kitty;
mod parser;
mod reader;
mod screen;
mod terminal;
mod width;

pub use event::{Button, Code, Direction, Event, Input, Key, Modifiers, Mouse, MouseKind, Rgb};
pub use screen::{Attributes, Color, Cursor, CursorShape, Screen, Size, Style};
pub use terminal::{BACKGROUND_QUERY, Capabilities, Pixels, Terminal, WindowSize, clipboard_copy};
pub use width::graphemes;

// The doc tests compile the example of the README, so the example follows the API.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
