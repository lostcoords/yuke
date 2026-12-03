//! Draw one page with each part of a `Screen`: colors, attributes, wide text, a clip, the cursor, the title, and a kitty
//! image.
//!
//! Run `mise exec -- cargo run -p kvik-term --example screen`. The arrow keys move the text in the box, tab changes
//! the shape of the cursor, and q or ctrl+c quits.

use std::io;
use std::sync::mpsc::{self, RecvError};

use kvik_term::{
    Attributes, Code, Color, Cursor, CursorShape, Event, Input, Modifiers, Pixels, Rgb, Screen, Style, Terminal, kitty,
};

/// The image of the page: a gradient of 64 × 32 pixels.
const IMAGE: &[u8] = include_bytes!("gradient.png");

/// The id of the image in the terminal.
const IMAGE_ID: u32 = 1;

/// The width of the image in cells. Its rows follow from its aspect and the size of a cell.
const IMAGE_COLUMNS: u16 = 16;

/// The text in the box. It is wider and longer than the box, so the clip cuts it on each side.
const TEXT: [&str; 9] = [
    "The box shows only its own cells: the clip cuts each row at its edges.",
    "The arrow keys move this text, also past the left and the top edge.",
    "中文の文字は二つのセルを使います。半分だけ見える文字は空白になります。",
    "An emoji 😀 and a flag 🇯🇵 take two cells too, and a tab\ttakes four.",
    "",
    "A row above or below the box is not drawn at all.",
    "A long row goes on past the right edge of the box, so the clip cuts it there, and then it goes on more.",
    "────────────────────────────────────────────────────────────────",
    "The last row.",
];

/// The cursor shapes that tab goes through.
const SHAPES: [CursorShape; 4] = [
    CursorShape::Block,
    CursorShape::Underline,
    CursorShape::Bar,
    CursorShape::Default,
];

/// The column where each part of the page starts, right of its label.
const CONTENT: u16 = 14;

/// What the keys change.
#[derive(Default)]
struct Page {
    /// How far the text in the box moved to the left and up.
    scroll: (i32, i32),
    /// The index of the cursor shape in [`SHAPES`].
    shape: usize,
    /// The rows of the image, or `None` when the terminal shows no kitty images.
    image_rows: Option<u16>,
}

fn main() -> io::Result<()> {
    let mut terminal = Terminal::open()?;

    // The reader thread sends each input to the main loop.
    let (send, inputs) = mpsc::channel();
    terminal.start_reader(move |input| {
        // A failed send means that the main loop ended.
        _ = send.send(input);
    })?;

    let size = terminal.size()?;
    let mut screen = Screen::new(size.cells);
    let mut page = Page::default();
    let mut out = Vec::new();

    // The terminal gets the image once, with the cells of its placeholders.
    if terminal.capabilities().kitty_images {
        let rows = image_rows(size.cell_pixels);
        kitty::upload(&mut out, IMAGE_ID, IMAGE);
        kitty::place(&mut out, IMAGE_ID, IMAGE_COLUMNS, rows);
        terminal.write_all(&out)?;
        page.image_rows = Some(rows);
    }

    loop {
        draw(&mut screen, &page);
        out.clear();
        screen.render(&mut out);
        terminal.write_all(&out)?;

        let key = match inputs.recv() {
            Ok(Input::Event(Event::Key(key))) => key,
            Ok(Input::Event(Event::Resize(size))) => {
                screen.resize(size.cells);
                continue;
            }
            Ok(Input::Event(_)) => continue,
            Ok(Input::Ended(error)) => return Err(error),
            Err(RecvError) => break,
        };

        let (column, row) = &mut page.scroll;
        match key.code {
            Code::Char('q') => break,
            Code::Char('c') if key.modifiers.contains(Modifiers::CTRL) => break,
            Code::Left => *column -= 1,
            Code::Right => *column += 1,
            Code::Up => *row -= 1,
            Code::Down => *row += 1,
            Code::Tab => page.shape = (page.shape + 1) % SHAPES.len(),
            _ => {}
        }
    }

    // The terminal frees the image. The drop of the terminal stops the reader and gives the device back to the shell.
    out.clear();
    kitty::delete(&mut out, IMAGE_ID);
    terminal.write_all(&out)
}

/// Draw the whole page from a clear grid.
fn draw(screen: &mut Screen, page: &Page) {
    screen.clear();
    let (column, row) = page.scroll;
    screen.set_title(Some(&format!("kvik-term screen · text at {column},{row}")));

    header(screen);
    colors(screen, 2);
    attributes(screen, 6);
    wide_text(screen, 8);
    clipped_box(screen, page, 10);
    image(screen, page, 19);
}

/// A bar on the first row with the name on the left and the keys on the right.
fn header(screen: &mut Screen) {
    let columns = screen.size().columns;
    let bar = Style {
        attributes: Attributes::BOLD | Attributes::REVERSE,
        ..Style::default()
    };
    screen.fill(0, 0, columns, 1, bar);
    screen.text(1, 0, "kvik-term screen", bar, 0..columns);
    let keys = "arrows move · tab cursor · q quits";
    let keys_column = i32::from(columns) - 1 - width(keys);
    screen.text(keys_column, 0, keys, bar, 0..columns);
}

/// The 16 colors of the theme, the gray ramp of the 256-color palette, and a 24-bit gradient.
fn colors(screen: &mut Screen, row: u16) {
    let columns = screen.size().columns;
    label(screen, row, "Colors");

    // Each color of the palette takes two cells.
    for (index, column) in (0..16).zip((CONTENT..columns).step_by(2)) {
        screen.fill(column, row, 2, 1, background(Color::Index(index)));
    }
    for (index, column) in (232..=255).zip((CONTENT..columns).step_by(2)) {
        screen.fill(column, row + 1, 2, 1, background(Color::Index(index)));
    }

    // The gradient goes from red on the left to blue on the right, to one cell before the right edge.
    let end = columns.saturating_sub(1);
    let span = u32::from(end.saturating_sub(CONTENT).max(1));
    for column in CONTENT..end {
        let red = u8::try_from(255 * u32::from(column - CONTENT) / span).unwrap_or(u8::MAX);
        let color = Color::Rgb(Rgb {
            red,
            green: 64,
            blue: u8::MAX - red,
        });
        screen.fill(column, row + 2, 1, 1, background(color));
    }
}

/// One word in each attribute, and an underline in a color of its own.
fn attributes(screen: &mut Screen, row: u16) {
    label(screen, row, "Attributes");
    let styled = |attributes: Attributes| Style {
        attributes,
        ..Style::default()
    };
    let red_underline = Style {
        underline_color: Color::Index(1),
        attributes: Attributes::UNDERLINE,
        ..Style::default()
    };
    let words = [
        ("bold", styled(Attributes::BOLD)),
        ("dim", styled(Attributes::DIM)),
        ("italic", styled(Attributes::ITALIC)),
        ("underline", styled(Attributes::UNDERLINE)),
        ("red underline", red_underline),
        ("reverse", styled(Attributes::REVERSE)),
    ];
    let mut column = i32::from(CONTENT);
    for (word, style) in words {
        let cells = screen.text(column, i32::from(row), word, style, 0..screen.size().columns);
        column += i32::try_from(cells).unwrap_or(i32::MAX) + 2;
    }
}

/// Graphemes of two cells: CJK, an emoji, and a flag. A combining accent takes no cell of its own.
fn wide_text(screen: &mut Screen, row: u16) {
    label(screen, row, "Wide text");
    let text = "中文字 · 😀 · 🇯🇵 · e\u{301} (an e with an accent)";
    let columns = screen.size().columns;
    screen.text(i32::from(CONTENT), i32::from(row), text, Style::default(), 0..columns);
}

/// A box with a border, and the moved text inside it, clipped to the inside of the box. The cursor sits in the top left
/// cell of the inside.
fn clipped_box(screen: &mut Screen, page: &Page, row: u16) {
    label(screen, row, "Clip");
    let size = screen.size();
    let (left, top) = (CONTENT - 1, row);
    let inner_width = size.columns.saturating_sub(left + 2).min(40);
    let inner_height = size.rows.saturating_sub(top + 2).min(6);
    if inner_width == 0 || inner_height == 0 {
        return;
    }

    // The border.
    let line = "─".repeat(usize::from(inner_width));
    let dim = Style {
        attributes: Attributes::DIM,
        ..Style::default()
    };
    let everywhere = 0..size.columns;
    let first = format!("┌{line}┐");
    screen.text(i32::from(left), i32::from(top), &first, dim, everywhere.clone());
    for border_row in top + 1..=top + inner_height {
        screen.text(i32::from(left), i32::from(border_row), "│", dim, everywhere.clone());
        let right = i32::from(left + inner_width + 1);
        screen.text(right, i32::from(border_row), "│", dim, everywhere.clone());
    }
    let bottom = i32::from(top + inner_height + 1);
    screen.text(i32::from(left), bottom, &format!("└{line}┘"), dim, everywhere);

    // The text. The clip cuts the columns, and the loop skips the rows outside the box.
    let (inside_left, inside_top) = (left + 1, top + 1);
    let clip = inside_left..inside_left + inner_width;
    let (scroll_column, scroll_row) = page.scroll;
    for (index, text) in (0..).zip(TEXT) {
        let text_row = i32::from(inside_top) + index - scroll_row;
        if (i32::from(inside_top)..i32::from(inside_top + inner_height)).contains(&text_row) {
            let text_column = i32::from(inside_left) - scroll_column;
            screen.text(text_column, text_row, text, Style::default(), clip.clone());
        }
    }

    screen.set_cursor(Some(Cursor {
        column: inside_left,
        row: inside_top,
        shape: SHAPES[page.shape],
    }));
}

/// The image from `row` down, as placeholder cells, or a line that says why it is missing.
fn image(screen: &mut Screen, page: &Page, row: u16) {
    label(screen, row, "Image");
    let columns = screen.size().columns;
    let Some(rows) = page.image_rows else {
        let dim = Style {
            attributes: Attributes::DIM,
            ..Style::default()
        };
        screen.text(
            i32::from(CONTENT),
            i32::from(row),
            "the terminal shows no kitty images",
            dim,
            0..columns,
        );
        return;
    };
    for image_row in 0..rows {
        let at = i32::from(row + image_row);
        screen.image(i32::from(CONTENT), at, IMAGE_ID, image_row, IMAGE_COLUMNS, 0..columns);
    }
}

/// The rows of the image at [`IMAGE_COLUMNS`] with cells of `cell` pixels, or with cells twice as high as wide.
fn image_rows(cell: Option<Pixels>) -> u16 {
    let (width, height) = cell.map_or((1, 2), |cell| (u32::from(cell.width), u32::from(cell.height)));
    let rows = (u32::from(IMAGE_COLUMNS) * width * 32).div_ceil(64 * height);
    u16::try_from(rows).unwrap_or(u16::MAX)
}

/// A bold label at the left of `row`.
fn label(screen: &mut Screen, row: u16, text: &str) {
    let bold = Style {
        attributes: Attributes::BOLD,
        ..Style::default()
    };
    screen.text(1, i32::from(row), text, bold, 0..screen.size().columns);
}

/// A style with only the background `color`.
fn background(color: Color) -> Style {
    Style {
        bg: color,
        ..Style::default()
    }
}

/// The cells of `text`, with the width rules of the grid.
fn width(text: &str) -> i32 {
    let cells: usize = kvik_term::graphemes(text).map(|(_, cells)| cells).sum();
    i32::try_from(cells).unwrap_or(i32::MAX)
}
