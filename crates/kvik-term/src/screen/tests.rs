use unicode_segmentation::UnicodeSegmentation;

use super::*;
use crate::width::grapheme_width;

/// A model terminal: it replays the bytes of a render into cells, as a terminal does.
struct Model {
    size: Size,
    cells: Vec<(String, Style)>,
    at: (u16, u16),
    style: Style,
    cursor_visible: bool,
    /// The DECSCUSR parameter of the last shape sequence, or `None` before one.
    shape: Option<u8>,
    /// The text that the model drew, without the escape sequences.
    drawn: String,
}

impl Model {
    /// A model whose cells hold `junk`, so a render must write every cell that it claims.
    fn new(size: Size, junk: &str) -> Self {
        let cells = vec![(junk.to_owned(), Style::default()); usize::from(size.columns) * usize::from(size.rows)];
        Self {
            size,
            cells,
            at: (0, 0),
            style: Style::default(),
            cursor_visible: true,
            shape: None,
            drawn: String::new(),
        }
    }

    fn replay(&mut self, bytes: &[u8]) {
        let text = std::str::from_utf8(bytes).expect("the render writes UTF-8");
        let mut rest = text;
        while !rest.is_empty() {
            if let Some(sequence) = rest.strip_prefix("\x1b[") {
                let end = sequence
                    .find(|character: char| ('@'..='~').contains(&character))
                    .expect("a final byte");
                self.control(&sequence[..end], &sequence[end..=end]);
                rest = &sequence[end + 1..];
                continue;
            }
            let end = rest.find('\x1b').unwrap_or(rest.len());
            for grapheme in rest[..end].graphemes(true) {
                self.draw(grapheme);
            }
            rest = &rest[end..];
        }
    }

    fn control(&mut self, params: &str, last: &str) {
        match (params, last) {
            ("?25", "l") => self.cursor_visible = false,
            ("?25", "h") => self.cursor_visible = true,
            (_, "q") => self.shape = Some(params.strip_suffix(' ').expect("a space before q").parse().unwrap()),
            (_, "H") => {
                let (row, column) = params.split_once(';').expect("row and column");
                self.at = (column.parse::<u16>().unwrap() - 1, row.parse::<u16>().unwrap() - 1);
            }
            (_, "m") => self.select(params),
            _ => {}
        }
    }

    fn select(&mut self, params: &str) {
        if let Some(underline) = params.strip_prefix("58:") {
            let parts: Vec<u8> = underline
                .split(':')
                .filter(|part| !part.is_empty())
                .map(|part| part.parse().unwrap())
                .collect();
            self.style.underline_color = match parts[..] {
                [5, index] => Color::Index(index),
                [2, red, green, blue] => Color::Rgb(Rgb { red, green, blue }),
                _ => panic!("underline color {underline}"),
            };
            return;
        }
        let numbers: Vec<u8> = params.split(';').map(|part| part.parse().unwrap()).collect();
        let mut numbers = numbers.into_iter();
        while let Some(number) = numbers.next() {
            let extended = |numbers: &mut std::vec::IntoIter<u8>| match numbers.next() {
                Some(5) => Color::Index(numbers.next().unwrap()),
                Some(2) => Color::Rgb(Rgb {
                    red: numbers.next().unwrap(),
                    green: numbers.next().unwrap(),
                    blue: numbers.next().unwrap(),
                }),
                other => panic!("extended color {other:?}"),
            };
            match number {
                0 => self.style = Style::default(),
                1 => self.style.attributes |= Attributes::BOLD,
                2 => self.style.attributes |= Attributes::DIM,
                3 => self.style.attributes |= Attributes::ITALIC,
                4 => self.style.attributes |= Attributes::UNDERLINE,
                7 => self.style.attributes |= Attributes::REVERSE,
                30..=37 => self.style.fg = Color::Index(number - 30),
                90..=97 => self.style.fg = Color::Index(number - 82),
                40..=47 => self.style.bg = Color::Index(number - 40),
                100..=107 => self.style.bg = Color::Index(number - 92),
                38 => self.style.fg = extended(&mut numbers),
                48 => self.style.bg = extended(&mut numbers),
                _ => panic!("SGR {number}"),
            }
        }
    }

    fn draw(&mut self, grapheme: &str) {
        let (column, row) = self.at;
        let width = u16::try_from(grapheme_width(grapheme)).unwrap();
        assert!(
            column + width <= self.size.columns,
            "{grapheme:?} drawn past the edge at {:?}",
            self.at
        );
        let columns = usize::from(self.size.columns);
        let index = usize::from(row) * columns + usize::from(column);
        // A terminal erases the other half of a wide grapheme that a draw covers in part. "?" marks the erased half,
        // and only a later draw of that cell removes the mark.
        if self.cells[index].0.is_empty() && column > 0 {
            self.cells[index - 1].0 = "?".to_owned();
        }
        let last = index + usize::from(width) - 1;
        if (last + 1) % columns != 0 && self.cells[last + 1].0.is_empty() {
            self.cells[last + 1].0 = "?".to_owned();
        }
        self.cells[index] = (grapheme.to_owned(), self.style);
        if width == 2 {
            self.cells[index + 1] = (String::new(), self.style);
        }
        self.at = (column + width, row);
        self.drawn.push_str(grapheme);
    }

    fn glyphs(&self) -> Vec<&str> {
        self.cells.iter().map(|(text, _)| text.as_str()).collect()
    }

    /// Render `screen` into the model, and check that the model then shows the cells and the cursor of the frame
    /// that `screen` held.
    fn show(&mut self, screen: &mut Screen) {
        let Size { columns, rows } = screen.size();
        let frame: Vec<(String, Style)> = (0..rows)
            .flat_map(|row| (0..columns).map(move |column| (column, row)))
            .map(|(column, row)| {
                let (text, _, style) = screen.cell(column, row).unwrap();
                (text.to_owned(), style)
            })
            .collect();
        let cursor = screen.cursor();
        self.replay(&render(screen));
        assert_eq!(self.cells, frame);
        assert_eq!(self.cursor_visible, cursor.is_some());
        if let Some(cursor) = cursor {
            assert_eq!(self.at, (cursor.column, cursor.row));
        }
    }
}

fn at(column: u16, row: u16, shape: CursorShape) -> Cursor {
    Cursor { column, row, shape }
}

fn size(columns: u16, rows: u16) -> Size {
    Size { columns, rows }
}

fn render(screen: &mut Screen) -> Vec<u8> {
    let mut out = Vec::new();
    screen.render(&mut out);
    out
}

/// Write `text` with no clip, and return its cells.
fn write(screen: &mut Screen, column: i32, row: i32, text: &str, style: Style) -> usize {
    screen.text(column, row, text, style, 0..u16::MAX)
}

fn red() -> Style {
    Style {
        fg: Color::Index(1),
        ..Style::default()
    }
}

#[test]
fn an_unchanged_frame_writes_nothing() {
    let mut screen = Screen::new(size(8, 2));
    write(&mut screen, 0, 0, "hello", Style::default());
    render(&mut screen);
    screen.clear();
    write(&mut screen, 0, 0, "hello", Style::default());
    assert_eq!(render(&mut screen), b"");
}

#[test]
fn a_written_space_on_a_blank_cell_writes_nothing() {
    let mut screen = Screen::new(size(3, 1));
    render(&mut screen);
    write(&mut screen, 0, 0, " ", Style::default());
    assert_eq!(render(&mut screen), b"");
}

#[test]
fn a_changed_cell_writes_only_that_cell() {
    let mut screen = Screen::new(size(10, 3));
    write(&mut screen, 0, 0, "abcdefghij", Style::default());
    let mut model = Model::new(size(10, 3), "#");
    model.replay(&render(&mut screen));
    model.drawn.clear();

    screen.clear();
    write(&mut screen, 0, 0, "abcdefghij", Style::default());
    write(&mut screen, 4, 0, "X", red());
    model.show(&mut screen);
    assert_eq!(model.drawn, "X");
}

#[test]
fn a_short_gap_in_the_same_style_writes_its_cells_instead_of_a_move() {
    let mut screen = Screen::new(size(12, 1));
    write(&mut screen, 0, 0, "ab中cdefghij", Style::default());
    let mut model = Model::new(size(12, 1), "#");
    model.replay(&render(&mut screen));
    model.drawn.clear();

    screen.clear();
    write(&mut screen, 0, 0, "Ab中Cdefghij", Style::default());
    write(&mut screen, 9, 0, "red", red());
    model.show(&mut screen);
    // The gap "b中" goes again in the current style. The gap before "red" is long, so a move skips it.
    assert_eq!(model.drawn, "Ab中Cred");
}

#[test]
fn a_short_gap_in_another_style_takes_a_move() {
    let mut screen = Screen::new(size(6, 1));
    write(&mut screen, 0, 0, "abcdef", Style::default());
    write(&mut screen, 1, 0, "b", red());
    let mut model = Model::new(size(6, 1), "#");
    model.replay(&render(&mut screen));
    model.drawn.clear();

    screen.clear();
    write(&mut screen, 0, 0, "AbCdef", Style::default());
    write(&mut screen, 1, 0, "b", red());
    model.show(&mut screen);
    assert_eq!(model.drawn, "AC");
}

#[test]
fn frames_on_the_terminal_match_the_grid() {
    let mut screen = Screen::new(size(6, 3));
    let mut model = Model::new(size(6, 3), "#");
    let bold = Style {
        attributes: Attributes::BOLD | Attributes::ITALIC,
        ..Style::default()
    };
    let colors = Style {
        fg: Color::Rgb(Rgb {
            red: 1,
            green: 2,
            blue: 3,
        }),
        bg: Color::Index(200),
        underline_color: Color::Index(9),
        attributes: Attributes::UNDERLINE,
    };
    // Each frame draws the steps up to its own, so a step draws over the cells of the steps before it.
    let steps: [&dyn Fn(&mut Screen); 7] = [
        &|screen| {
            write(screen, 0, 0, "中文字", Style::default());
            write(screen, 0, 1, "abcdef", bold);
        },
        // Narrow text over the second half of a wide grapheme.
        &|screen| {
            write(screen, 1, 0, "x", colors);
        },
        // A wide grapheme over the tail of one wide grapheme and the head of the next one.
        &|screen| {
            write(screen, 3, 0, "本", red());
        },
        // Wide graphemes over narrow ones.
        &|screen| {
            write(screen, 1, 1, "日本", red());
            write(screen, 3, 0, "y", Style::default());
        },
        &|screen| {
            screen.fill(1, 0, 2, 3, colors);
            screen.set_cursor(Some(at(5, 2, CursorShape::Default)));
        },
        &|screen| {
            screen.clear();
            write(screen, 0, 2, "👩\u{200d}🚀🇺🇸z", bold);
        },
        &|screen| {
            write(screen, 5, 2, "中", red());
            screen.set_cursor(None);
        },
    ];
    for count in 1..=steps.len() {
        screen.clear();
        for step in &steps[..count] {
            step(&mut screen);
        }
        model.show(&mut screen);
    }
}

#[test]
fn a_wide_grapheme_past_the_right_edge_leaves_a_blank() {
    let mut screen = Screen::new(size(3, 1));
    assert_eq!(write(&mut screen, 0, 0, "ab中", red()), 4);
    let mut model = Model::new(size(3, 1), "#");
    model.replay(&render(&mut screen));
    assert_eq!(model.glyphs(), ["a", "b", " "]);
    assert_eq!(model.cells[2].1, red());
}

#[test]
fn a_clip_inside_the_grid_blanks_a_split_grapheme_and_counts_the_cells_after_it() {
    let mut screen = Screen::new(size(8, 1));
    assert_eq!(screen.text(1, 0, "ab中cd", red(), 0..4), 6);
    let mut model = Model::new(size(8, 1), "#");
    model.replay(&render(&mut screen));
    assert_eq!(model.glyphs(), [" ", "a", "b", " ", " ", " ", " ", " "]);
    assert_eq!(model.cells[3].1, red());
    assert_eq!(model.cells[4].1, Style::default());
}

#[test]
fn a_clip_at_an_edge_hides_the_cells_before_it_and_blanks_a_split_grapheme() {
    let mut screen = Screen::new(size(6, 2));
    // `中` starts left of the grid, so its cell in the grid is blank.
    assert_eq!(write(&mut screen, -1, 0, "中bc", red()), 4);
    // `a` lies left of the clip, and the clip splits `中`.
    assert_eq!(screen.text(0, 1, "a中x", red(), 2..u16::MAX), 4);
    let mut model = Model::new(size(6, 2), "#");
    model.replay(&render(&mut screen));
    assert_eq!(
        model.glyphs(),
        [" ", "b", "c", " ", " ", " ", " ", " ", " ", "x", " ", " "]
    );
    assert_eq!(
        [model.cells[0].1, model.cells[7].1, model.cells[8].1],
        [red(), Style::default(), red()]
    );
}

#[test]
fn a_row_above_or_below_the_grid_draws_nothing_and_counts_the_cells() {
    let mut screen = Screen::new(size(3, 1));
    assert_eq!(write(&mut screen, 0, -1, "ab中", red()), 4);
    assert_eq!(write(&mut screen, 0, 1, "ab中", red()), 4);
    let mut model = Model::new(size(3, 1), "#");
    model.replay(&render(&mut screen));
    assert_eq!(model.glyphs(), [" ", " ", " "]);
}

#[test]
fn text_drops_control_characters_and_returns_the_cells_of_the_text() {
    let mut screen = Screen::new(size(6, 1));
    assert_eq!(write(&mut screen, 1, 0, "ab\u{1b}中", Style::default()), 4);
    let mut model = Model::new(size(6, 1), "#");
    model.replay(&render(&mut screen));
    assert_eq!(model.glyphs(), [" ", "a", "b", "中", "", " "]);
}

#[test]
fn a_tab_takes_four_blank_cells_and_clips_at_the_right_edge() {
    let mut screen = Screen::new(size(8, 2));
    assert_eq!(write(&mut screen, 1, 0, "a\tb", red()), 6);
    assert_eq!(write(&mut screen, 5, 1, "\tz", red()), 5);
    let mut model = Model::new(size(8, 2), "#");
    model.replay(&render(&mut screen));
    assert_eq!(
        model.glyphs(),
        [
            " ", "a", " ", " ", " ", " ", "b", " ", " ", " ", " ", " ", " ", " ", " ", " "
        ]
    );
    assert_eq!(model.cells[3].1, red());
}

#[test]
fn a_resize_writes_every_cell() {
    let mut screen = Screen::new(size(4, 1));
    write(&mut screen, 0, 0, "abcd", Style::default());
    render(&mut screen);
    screen.resize(size(5, 2));
    write(&mut screen, 0, 1, "e", Style::default());
    Model::new(size(5, 2), "#").show(&mut screen);
}

#[test]
fn a_repaint_writes_every_cell_of_the_same_frame() {
    let mut screen = Screen::new(size(3, 1));
    write(&mut screen, 0, 0, "abc", Style::default());
    render(&mut screen);
    screen.clear();
    write(&mut screen, 0, 0, "abc", Style::default());
    screen.repaint();
    let mut model = Model::new(size(3, 1), "#");
    model.replay(&render(&mut screen));
    assert_eq!(model.drawn, "abc");
}

#[test]
fn a_title_is_written_when_it_changes_and_again_after_a_repaint_or_a_resize() {
    let mut screen = Screen::new(size(2, 1));
    render(&mut screen);
    // The control characters go, so the title cannot end its sequence early.
    screen.set_title(Some("a\x1b]0;b\x07c"));
    assert_eq!(render(&mut screen), b"\x1b]2;a]0;bc\x1b\\");
    screen.clear();
    assert_eq!(render(&mut screen), b"");
    screen.repaint();
    assert!(render(&mut screen).starts_with(b"\x1b]2;a]0;bc\x1b\\\x1b[?2026h"));
    screen.resize(size(3, 1));
    assert!(render(&mut screen).starts_with(b"\x1b]2;a]0;bc\x1b\\\x1b[?2026h"));
    // No title brings back the title of the shell that the entry pushed, and pushes it again.
    screen.set_title(None);
    assert_eq!(render(&mut screen), b"\x1b[23;2t\x1b[22;2t");
    assert_eq!(render(&mut screen), b"");
}

#[test]
fn a_moved_cursor_writes_no_cell() {
    let mut screen = Screen::new(size(4, 2));
    write(&mut screen, 0, 0, "ab", Style::default());
    let mut model = Model::new(size(4, 2), "#");
    model.replay(&render(&mut screen));
    model.drawn.clear();
    screen.clear();
    write(&mut screen, 0, 0, "ab", Style::default());
    screen.set_cursor(Some(at(3, 1, CursorShape::Default)));
    model.show(&mut screen);
    assert_eq!(model.drawn, "");
}

#[test]
fn a_cursor_outside_the_grid_is_hidden() {
    let mut screen = Screen::new(size(4, 2));
    screen.set_cursor(Some(at(4, 0, CursorShape::Default)));
    let mut model = Model::new(size(4, 2), "#");
    model.replay(&render(&mut screen));
    assert!(!model.cursor_visible);
}

#[test]
fn a_shape_change_writes_the_shape_and_a_repaint_writes_it_again() {
    let mut screen = Screen::new(size(4, 2));
    let mut model = Model::new(size(4, 2), "#");
    // A new terminal shows the shape of its settings, so the default shape writes nothing.
    screen.set_cursor(Some(at(1, 0, CursorShape::Default)));
    model.replay(&render(&mut screen));
    assert_eq!(model.shape, None);
    screen.clear();
    screen.set_cursor(Some(at(1, 0, CursorShape::Bar)));
    model.replay(&render(&mut screen));
    assert_eq!(model.shape, Some(6));
    // This render changes only the shape. It writes no cell.
    model.drawn.clear();
    screen.clear();
    screen.set_cursor(Some(at(1, 0, CursorShape::Block)));
    model.replay(&render(&mut screen));
    assert_eq!((model.shape, model.drawn.as_str()), (Some(2), ""));
    // A hidden cursor keeps the shape on the terminal. A later frame with the same shape writes no shape.
    screen.clear();
    render(&mut screen);
    screen.clear();
    screen.set_cursor(Some(at(2, 1, CursorShape::Block)));
    model.shape = None;
    model.replay(&render(&mut screen));
    assert_eq!(model.shape, None);
    // After a repaint the terminal shape is unknown, also through a frame that hides the cursor.
    screen.clear();
    screen.repaint();
    render(&mut screen);
    screen.clear();
    screen.set_cursor(Some(at(2, 1, CursorShape::Block)));
    model.show(&mut screen);
    assert_eq!(model.shape, Some(2));
}

#[test]
fn a_full_style_table_makes_the_next_clear_repaint_every_cell() {
    let mut screen = Screen::new(size(3, 1));
    let mut model = Model::new(size(3, 1), "#");
    let blue = |index: usize| {
        let [blue, green, red, ..] = index.to_le_bytes();
        Style {
            bg: Color::Rgb(Rgb { red, green, blue }),
            ..Style::default()
        }
    };
    write(&mut screen, 1, 0, "ab", red());
    model.replay(&render(&mut screen));
    model.drawn.clear();

    // Each fill adds a style, as an animation in 24-bit color does.
    for index in 0..=TABLE_LIMIT {
        screen.fill(0, 0, 1, 1, blue(index));
    }
    screen.clear();
    // After the reset, bold takes the id that red had, so only a repaint writes these cells.
    let bold = Style {
        attributes: Attributes::BOLD,
        ..Style::default()
    };
    write(&mut screen, 1, 0, "ab", bold);
    model.show(&mut screen);
    assert_eq!(model.drawn, " ab");
}

#[test]
fn a_long_grapheme_renders_whole() {
    let family = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
    let mut screen = Screen::new(size(4, 1));
    write(&mut screen, 0, 0, family, Style::default());
    let mut model = Model::new(size(4, 1), "#");
    model.replay(&render(&mut screen));
    assert_eq!(model.drawn, format!("{family}  "));
}

/// The style of the cells of the kitty image 0x010203.
fn image_style() -> Style {
    Style {
        fg: Color::Rgb(Rgb {
            red: 1,
            green: 2,
            blue: 3,
        }),
        ..Style::default()
    }
}

/// The cells of the first row of `screen`.
fn first_row(screen: &Screen) -> Vec<(&str, u8, Style)> {
    (0..screen.size().columns)
        .map(|column| screen.cell(column, 0).unwrap())
        .collect()
}

#[test]
fn an_image_row_that_starts_left_of_the_grid_gives_its_first_shown_cell_the_row_and_the_column() {
    let mut screen = Screen::new(size(4, 1));
    // Row 2 of the image from the column left of the grid, so column 1 of the image is the first shown cell.
    screen.image(-1, 0, 0x0001_0203, 2, 3, 0..u16::MAX);
    assert_eq!(
        first_row(&screen),
        [
            ("\u{10eeee}\u{030e}\u{030d}", 1, image_style()),
            ("\u{10eeee}", 1, image_style()),
            (" ", 1, Style::default()),
            (" ", 1, Style::default()),
        ]
    );
}

#[test]
fn an_image_row_that_a_clip_cuts_gives_its_first_shown_cell_the_row_and_the_column() {
    let mut screen = Screen::new(size(4, 1));
    // The clip shows only column 2 of the grid, which is column 1 of the image.
    screen.image(1, 0, 0x0001_0203, 0, 3, 2..3);
    assert_eq!(
        first_row(&screen),
        [
            (" ", 1, Style::default()),
            (" ", 1, Style::default()),
            ("\u{10eeee}\u{0305}\u{030d}", 1, image_style()),
            (" ", 1, Style::default()),
        ]
    );
}

#[test]
fn a_frame_with_an_image_writes_its_placeholders_in_the_color_of_the_id() {
    let mut screen = Screen::new(size(3, 1));
    screen.image(0, 0, 0x0001_0203, 0, 3, 0..u16::MAX);
    let mut model = Model::new(size(3, 1), "#");
    model.show(&mut screen);
    assert_eq!(
        model.glyphs(),
        ["\u{10eeee}\u{0305}\u{0305}", "\u{10eeee}", "\u{10eeee}"]
    );
    assert_eq!(model.cells[2].1, image_style());
}
