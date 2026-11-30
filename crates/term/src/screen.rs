//! A cell grid that diffs frames. The caller clears the next frame, draws it, and [`Screen::render`] writes
//! the escape bytes that turn the last frame into it.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;
use std::io::Write as _;
use std::ops::{BitOr, BitOrAssign, Range};

use crate::event::Rgb;
use crate::kitty::{DIACRITICS, PLACEHOLDER};
use crate::width::graphemes;

/// The size of a terminal in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Size {
    /// The cells in a row.
    pub columns: u16,
    /// The rows.
    pub rows: u16,
}

/// A terminal color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Color {
    /// The default color of the terminal.
    #[default]
    Default,
    /// An entry of the 256-color palette. Entries 0 to 15 follow the theme of the terminal.
    Index(u8),
    /// A 24-bit color.
    Rgb(Rgb),
}

/// Text attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Attributes(u8);

impl Attributes {
    /// No attribute.
    pub const NONE: Self = Self(0);
    /// Bold.
    pub const BOLD: Self = Self(1);
    /// Dim.
    pub const DIM: Self = Self(1 << 1);
    /// Italic.
    pub const ITALIC: Self = Self(1 << 2);
    /// Underline.
    pub const UNDERLINE: Self = Self(1 << 3);
    /// Reverse video.
    pub const REVERSE: Self = Self(1 << 4);

    /// True when the set holds each attribute of `other`.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for Attributes {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOrAssign for Attributes {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// The look of a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Style {
    /// The text color.
    pub fg: Color,
    /// The background color.
    pub bg: Color,
    /// The underline color. It does not turn the underline on.
    pub underline_color: Color,
    /// The attributes.
    pub attributes: Attributes,
}

/// The shape of the cursor. `Default` is the shape of the terminal settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CursorShape {
    /// The shape of the terminal settings.
    #[default]
    Default,
    /// A steady block.
    Block,
    /// A steady underline.
    Underline,
    /// A steady bar.
    Bar,
}

/// A shown cursor: its cell and its shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cursor {
    /// The column of the cell.
    pub column: u16,
    /// The row of the cell.
    pub row: u16,
    /// The shape.
    pub shape: CursorShape,
}

/// The grapheme of a cell. Any one code point fits inline. A longer grapheme lives once in the grapheme table of the
/// screen, and the cell holds its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Glyph {
    Inline {
        length: u8,
        bytes: [u8; 4],
    },
    /// The id as bytes, not as a `u32`, so the glyph needs no alignment and the cell stays at 12 bytes.
    Long([u8; 4]),
}

impl Glyph {
    // The unused bytes are zero, as in `Screen::glyph`, so a written space equals a blank cell.
    const SPACE: Self = Self::Inline {
        length: 1,
        bytes: [b' ', 0, 0, 0],
    };
    /// The second cell of a wide grapheme. The terminal draws it with the first cell.
    const TAIL: Self = Self::Inline {
        length: 0,
        bytes: [0; 4],
    };
}

/// A cell of a grid. It owns no memory, so a clear, a copy, and a compare of a grid stay cheap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cell {
    glyph: Glyph,
    /// 1 or 2 for a grapheme, 0 for the tail of a wide grapheme.
    width: u8,
    /// The id of the style in the style table of the screen.
    style: u32,
}

impl Cell {
    fn blank(style: u32) -> Self {
        Self {
            glyph: Glyph::SPACE,
            width: 1,
            style,
        }
    }

    fn tail(style: u32) -> Self {
        Self {
            glyph: Glyph::TAIL,
            width: 0,
            style,
        }
    }
}

/// The id of the default style, the first value of each style table.
const DEFAULT_STYLE: u32 = 0;

/// The styles that make a clear empty the style table and repaint. Without a limit, a stream of new styles, such as an
/// animation in 24-bit color, would grow the table for ever.
const TABLE_LIMIT: usize = 1 << 16;

/// Each value once, with an id. The ids stay the same from frame to frame, so the cells of two frames compare by id.
#[derive(Debug, Default)]
struct Table<T> {
    values: Vec<T>,
    ids: HashMap<T, u32>,
}

impl<T: Clone + Eq + Hash> Table<T> {
    fn id<Q>(&mut self, value: &Q) -> u32
    where
        T: Borrow<Q>,
        Q: Hash + Eq + ToOwned<Owned = T> + ?Sized,
    {
        if let Some(&id) = self.ids.get(value) {
            return id;
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a table holds far fewer than u32::MAX values"
        )]
        let id = self.values.len() as u32;
        self.values.push(value.to_owned());
        self.ids.insert(value.to_owned(), id);
        id
    }

    fn get(&self, id: u32) -> &T {
        &self.values[id as usize]
    }
}

fn style_table() -> Table<Style> {
    let mut styles = Table::default();
    styles.id(&Style::default());
    styles
}

/// The next frame and the frame on the terminal.
#[derive(Debug)]
pub struct Screen {
    size: Size,
    next: Vec<Cell>,
    shown: Vec<Cell>,
    /// The styles of the cells of both frames.
    styles: Table<Style>,
    /// The graphemes of more than 4 bytes in the cells of both frames.
    graphemes: Table<String>,
    cursor: Option<Cursor>,
    shown_cursor: Option<Cursor>,
    /// The cursor shape on the terminal, or `None` when it is unknown. A hidden cursor keeps its shape.
    shown_shape: Option<CursorShape>,
    /// The terminal content is unknown, so the next render writes every cell.
    repaint: bool,
    /// The window title of the frames. `None` leaves the title of the shell.
    title: Option<String>,
    /// The window title on the terminal, or `None` when it is the title of the shell or unknown.
    shown_title: Option<String>,
}

impl Screen {
    /// A blank screen of `size`. The first render writes every cell.
    pub fn new(size: Size) -> Self {
        let cells = usize::from(size.columns) * usize::from(size.rows);
        Self {
            size,
            next: vec![Cell::blank(DEFAULT_STYLE); cells],
            shown: vec![Cell::blank(DEFAULT_STYLE); cells],
            styles: style_table(),
            graphemes: Table::default(),
            cursor: None,
            shown_cursor: None,
            // A new terminal shows the shape of its settings.
            shown_shape: Some(CursorShape::Default),
            repaint: true,
            title: None,
            shown_title: None,
        }
    }

    /// The size of the grid.
    pub fn size(&self) -> Size {
        self.size
    }

    /// Change the size and blank the grid. The title stays. The next render writes every cell, the cursor shape, and
    /// the title.
    pub fn resize(&mut self, size: Size) {
        let title = self.title.take();
        *self = Self::new(size);
        self.shown_shape = None;
        self.title = title;
    }

    /// Write every cell, the cursor shape, and the title at the next render, for a terminal whose content changed
    /// under the screen, such as after a suspend.
    pub fn repaint(&mut self) {
        self.repaint = true;
        self.shown_shape = None;
        self.shown_title = None;
    }

    /// Show `title` as the window title from the next render on, or the title of the shell with `None`. A clear of the
    /// frame keeps the title. The screen drops control characters, so a title cannot end its own sequence.
    pub fn set_title(&mut self, title: Option<&str>) {
        self.title = title.map(|title| title.chars().filter(|char| !char.is_control()).collect());
    }

    /// Blank the next frame with the default style and hide its cursor.
    pub fn clear(&mut self) {
        if self.styles.values.len() > TABLE_LIMIT {
            // The cells of the shown frame lose their ids, so the next render writes every cell.
            self.styles = style_table();
            self.repaint = true;
        }
        self.next.fill(Cell::blank(DEFAULT_STYLE));
        self.cursor = None;
    }

    /// Blank the cells of a rectangle from `column` and `row` with `style`. The grid clips the rectangle.
    pub fn fill(&mut self, column: u16, row: u16, width: u16, height: u16, style: Style) {
        let right = column.saturating_add(width).min(self.size.columns);
        let bottom = row.saturating_add(height).min(self.size.rows);
        let style = self.styles.id(&style);
        for line in row..bottom {
            for at in column..right {
                self.put(at, line, Cell::blank(style));
            }
        }
    }

    /// Write `text` on `row` from `column`, and return the width of the whole text in cells, also of the part that does
    /// not show. Only the columns of `clip` show, and the grid clips it too. `column` can lie left of the grid, and a row outside
    /// the grid only counts. A tab gives blank cells, and the grid drops other control characters. A grapheme that the
    /// clip splits leaves its shown cells blank.
    pub fn text(&mut self, column: i32, row: i32, text: &str, style: Style, clip: Range<u16>) -> usize {
        let (row, clip) = match u16::try_from(row) {
            Ok(row) if row < self.size.rows => (row, clip.start..clip.end.min(self.size.columns)),
            _ => (0, 0..0),
        };
        let style = self.styles.id(&style);
        let (mut at, mut total) = (column, 0);
        for (grapheme, cells) in graphemes(text) {
            let start = at;
            // A grapheme takes at most 4 cells.
            at = at.saturating_add(i32::try_from(cells).unwrap_or(i32::MAX));
            total += cells;
            // A start or an end outside the cells of a grid is outside the clip too.
            let (Ok(from), Ok(to)) = (
                u16::try_from(start.max(i32::from(clip.start))),
                u16::try_from(at.min(i32::from(clip.end))),
            ) else {
                continue;
            };
            if from >= to {
                continue;
            }
            if grapheme == "\t" || usize::from(to - from) < cells {
                // A tab and a split grapheme fill their cells with blanks, so the grid stores no control character.
                for blank in from..to {
                    self.put(blank, row, Cell::blank(style));
                }
                continue;
            }
            let width = if cells == 1 { 1 } else { 2 };
            let glyph = self.glyph(grapheme);
            self.put(from, row, Cell { glyph, width, style });
        }
        total
    }

    /// Write the row `image_row` of the kitty image `id` on `row` from `column`, as `columns` placeholder cells. Only the
    /// columns of `clip` show, and the grid clips it too. `column` can lie left of the grid, and a row outside the grid
    /// draws nothing. The image takes the low 24 bits of `id`, and at most 297 rows and columns. The terminal draws
    /// the image once it has the image and a virtual placement of it.
    pub fn image(&mut self, column: i32, row: i32, id: u32, image_row: u16, columns: u16, clip: Range<u16>) {
        let (Ok(row), Some(&row_mark)) = (u16::try_from(row), DIACRITICS.get(usize::from(image_row))) else {
            return;
        };
        if row >= self.size.rows {
            return;
        }
        let [_, red, green, blue] = id.to_be_bytes();
        let style = self.styles.id(&Style {
            fg: Color::Rgb(Rgb { red, green, blue }),
            ..Style::default()
        });
        let bare = self.glyph(PLACEHOLDER.encode_utf8(&mut [0; 4]));
        let shown = clip.start..clip.end.min(self.size.columns);
        let mut first = true;
        for (image_column, &column_mark) in (0..columns).zip(&DIACRITICS) {
            let at = u16::try_from(column.saturating_add(i32::from(image_column)));
            let Some(at) = at.ok().filter(|at| shown.contains(at)) else {
                continue;
            };
            // The cells after the first one of a row continue it, so only the first one needs its row and its column.
            // The first shown cell gets both also after a cut on the left, where the continuation would guess wrong.
            let glyph = if first {
                first = false;
                self.glyph(&String::from_iter([PLACEHOLDER, row_mark, column_mark]))
            } else {
                bare
            };
            self.put(at, row, Cell { glyph, width: 1, style });
        }
    }

    /// Show the cursor of the next frame, or hide it with `None`. A cursor outside the grid is hidden.
    pub fn set_cursor(&mut self, cursor: Option<Cursor>) {
        self.cursor = cursor.filter(|cursor| cursor.column < self.size.columns && cursor.row < self.size.rows);
    }

    /// The grapheme, its width in cells, and the style at a cell of the next frame. The second cell of a wide grapheme
    /// has width 0 and no grapheme.
    pub fn cell(&self, column: u16, row: u16) -> Option<(&str, u8, Style)> {
        if column >= self.size.columns || row >= self.size.rows {
            return None;
        }
        let cell = &self.next[usize::from(row) * usize::from(self.size.columns) + usize::from(column)];
        // The bytes come from a `str` in `Screen::glyph`, so they stay UTF-8.
        let text = std::str::from_utf8(self.bytes(&cell.glyph)).unwrap_or_default();
        Some((text, cell.width, *self.styles.get(cell.style)))
    }

    /// The cursor of the next frame.
    pub fn cursor(&self) -> Option<Cursor> {
        self.cursor
    }

    /// Append to `out` the bytes that turn the shown frame into the next frame, inside a synchronized update. An
    /// unchanged frame appends nothing. After the call the next frame holds an old frame, so clear it before a draw.
    pub fn render(&mut self, out: &mut Vec<u8>) {
        if self.title != self.shown_title {
            match &self.title {
                Some(title) => write_bytes(out, format_args!("\x1b]2;{title}\x1b\\")),
                // The terminal saved the title of the shell at the entry, so a pop brings it back and a push saves it
                // again for the next pop.
                None => out.extend_from_slice(b"\x1b[23;2t\x1b[22;2t"),
            }
            self.shown_title.clone_from(&self.title);
        }
        if !self.repaint && self.cursor == self.shown_cursor && self.next == self.shown {
            return;
        }
        out.extend_from_slice(b"\x1b[?2026h\x1b[?25l\x1b[0m");
        let mut style = DEFAULT_STYLE;
        let mut at: Option<(u16, u16)> = None;
        for row in 0..self.size.rows {
            for column in 0..self.size.columns {
                let index = usize::from(row) * usize::from(self.size.columns) + usize::from(column);
                let cell = &self.next[index];
                if cell.width == 0 || (!self.repaint && self.shown[index] == *cell) {
                    continue;
                }
                if at != Some((column, row)) {
                    // A short gap of unchanged cells in the current style costs fewer bytes than a cursor move.
                    if let Some((from, on)) = at
                        && on == row
                        && column - from <= SHORT_GAP
                        && let gap = &self.next[index - usize::from(column - from)..index]
                        && gap.iter().all(|skipped| skipped.style == style)
                    {
                        // The tail of a wide grapheme has no bytes, so its head writes both cells.
                        for skipped in gap {
                            out.extend_from_slice(self.bytes(&skipped.glyph));
                        }
                    } else {
                        move_to(out, column, row);
                    }
                }
                if cell.style != style {
                    write_style(out, *self.styles.get(cell.style));
                    style = cell.style;
                }
                out.extend_from_slice(self.bytes(&cell.glyph));
                at = Some((column.saturating_add(u16::from(cell.width)), row));
            }
        }
        out.extend_from_slice(b"\x1b[0m");
        if let Some(cursor) = self.cursor {
            move_to(out, cursor.column, cursor.row);
            if self.shown_shape != Some(cursor.shape) {
                let code = match cursor.shape {
                    CursorShape::Default => 0,
                    CursorShape::Block => 2,
                    CursorShape::Underline => 4,
                    CursorShape::Bar => 6,
                };
                write_bytes(out, format_args!("\x1b[{code} q"));
                self.shown_shape = Some(cursor.shape);
            }
            out.extend_from_slice(b"\x1b[?25h");
        }
        out.extend_from_slice(b"\x1b[?2026l");
        // A swap needs no copy of the cells, and the caller clears the next frame anyway.
        std::mem::swap(&mut self.shown, &mut self.next);
        self.shown_cursor = self.cursor;
        self.repaint = false;
    }

    /// Set one cell of the next frame. A cell that covers half of a wide grapheme blanks the other half.
    fn put(&mut self, column: u16, row: u16, cell: Cell) {
        let columns = usize::from(self.size.columns);
        let index = usize::from(row) * columns + usize::from(column);
        let wide = cell.width == 2;
        if self.next[index].width == 0 && column > 0 {
            let head = &mut self.next[index - 1];
            *head = Cell::blank(head.style);
        }
        if self.next[index].width == 2 && !wide {
            let tail = &mut self.next[index + 1];
            *tail = Cell::blank(tail.style);
        }
        if wide {
            if self.next[index + 1].width == 2 && usize::from(column) + 2 < columns {
                let tail = &mut self.next[index + 2];
                *tail = Cell::blank(tail.style);
            }
            self.next[index + 1] = Cell::tail(cell.style);
        }
        self.next[index] = cell;
    }

    /// The glyph of `grapheme`. A grapheme of more than 4 bytes goes in the grapheme table.
    fn glyph(&mut self, grapheme: &str) -> Glyph {
        if grapheme.len() > 4 {
            return Glyph::Long(self.graphemes.id(grapheme).to_le_bytes());
        }
        let mut bytes = [0; 4];
        bytes[..grapheme.len()].copy_from_slice(grapheme.as_bytes());
        #[expect(clippy::cast_possible_truncation, reason = "the length is at most 4")]
        let length = grapheme.len() as u8;
        Glyph::Inline { length, bytes }
    }

    /// The UTF-8 bytes of `glyph`.
    fn bytes<'a>(&'a self, glyph: &'a Glyph) -> &'a [u8] {
        match glyph {
            Glyph::Inline { length, bytes } => &bytes[..usize::from(*length)],
            Glyph::Long(id) => self.graphemes.get(u32::from_le_bytes(*id)).as_bytes(),
        }
    }
}

/// The longest gap of unchanged cells that a render writes again instead of a cursor move. A move takes about 8 bytes.
const SHORT_GAP: u16 = 3;

fn move_to(out: &mut Vec<u8>, column: u16, row: u16) {
    write_bytes(
        out,
        format_args!("\x1b[{};{}H", u32::from(row) + 1, u32::from(column) + 1),
    );
}

/// Write one SGR sequence that sets the whole style. The underline color goes in its own sequence, because a terminal
/// that does not know it can misread the parameters after it.
fn write_style(out: &mut Vec<u8>, style: Style) {
    out.extend_from_slice(b"\x1b[0");
    for (attribute, code) in [
        (Attributes::BOLD, ";1"),
        (Attributes::DIM, ";2"),
        (Attributes::ITALIC, ";3"),
        (Attributes::UNDERLINE, ";4"),
        (Attributes::REVERSE, ";7"),
    ] {
        if style.attributes.contains(attribute) {
            out.extend_from_slice(code.as_bytes());
        }
    }
    write_color(out, style.fg, 30, 90, 38);
    write_color(out, style.bg, 40, 100, 48);
    out.push(b'm');
    match style.underline_color {
        Color::Default => {}
        Color::Index(index) => write_bytes(out, format_args!("\x1b[58:5:{index}m")),
        Color::Rgb(Rgb { red, green, blue }) => write_bytes(out, format_args!("\x1b[58:2::{red}:{green}:{blue}m")),
    }
}

/// Write the parameters of one color: `base` for colors 0 to 7, `bright` for 8 to 15, `extended` for the rest.
fn write_color(out: &mut Vec<u8>, color: Color, base: u8, bright: u8, extended: u8) {
    match color {
        Color::Default => {}
        Color::Index(index @ 0..=7) => write_bytes(out, format_args!(";{}", base + index)),
        Color::Index(index @ 8..=15) => write_bytes(out, format_args!(";{}", bright + index - 8)),
        Color::Index(index) => write_bytes(out, format_args!(";{extended};5;{index}")),
        Color::Rgb(Rgb { red, green, blue }) => write_bytes(out, format_args!(";{extended};2;{red};{green};{blue}")),
    }
}

fn write_bytes(out: &mut Vec<u8>, arguments: std::fmt::Arguments<'_>) {
    // Numbers format into a vector with no error.
    _ = out.write_fmt(arguments);
}

#[cfg(test)]
mod tests;
