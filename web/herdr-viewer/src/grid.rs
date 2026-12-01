//! Pure snapshot core: Herdr's visible-screen ANSI bytes become a bounded,
//! read-only cell grid through Rio's terminal state engine.
//!
//! The bytes are untrusted pane output. They only ever drive terminal state
//! in a fresh, throwaway surface; nothing here produces markup. Every event
//! the terminal raises toward a host (replies to the child, clipboard writes,
//! titles, bells, notifications, close requests) goes to an inert delegate
//! and is dropped. Links, selection and images are never read back.

use std::sync::Arc;

use librio::{
    AnsiColor, Engine, NamedColor, RenderState, StyleFlags, SurfaceDelegate, SurfaceDesc, SurfaceId,
};

/// The largest snapshot interpreted; the Fleet capture route bounds to the same size.
pub const MAX_SNAPSHOT_BYTES: usize = 64 * 1_024;
/// Grid sides beyond these are clipped; aligned with `MAX_PANE_CELLS` and `HERDR_VIEWER_MAX_CELLS`.
pub const MAX_COLUMNS: u16 = 500;
pub const MAX_ROWS: u16 = 500;
/// librio refuses a side smaller than two cells.
pub const MIN_SIDE: u16 = 2;
/// Width used when the pane size is unknown.
pub const DEFAULT_COLUMNS: u16 = 80;
/// Nominal cell pixels reported to the terminal (only for pixel-size queries).
const CELL_PIXEL_WIDTH: u16 = 8;
const CELL_PIXEL_HEIGHT: u16 = 16;
/// A snapshot keeps no history.
const SCROLLBACK_LINES: usize = 0;
/// CAN aborts any escape sequence a clipped snapshot left open; then end any
/// synchronized update so the grid is always readable.
const SNAPSHOT_END: &[u8] = b"\x18\x1b[?2026l";
/// Dim and faint colors keep this fraction of their intensity.
const DIM_NUMERATOR: u16 = 2;
const DIM_DENOMINATOR: u16 = 3;
/// Bright Catppuccin chromatic colors lift each channel this fraction toward white.
const BRIGHTEN_NUMERATOR: u16 = 1;
const BRIGHTEN_DENOMINATOR: u16 = 5;
const MAX_CHANNEL: u16 = u8::MAX as u16;
/// Base of the xterm 6x6x6 color cube and its channel levels.
const CUBE_BASE: u8 = 16;
const CUBE_SIDE: u8 = 6;
const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
/// Base, start and step of the xterm grayscale ramp.
const GRAY_BASE: u8 = 232;
const GRAY_START: u8 = 8;
const GRAY_STEP: u8 = 10;
const WIDE: u8 = 1;
const SPACER: u8 = 2;
const LEADING_SPACER: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

const fn brighten(color: Rgb) -> Rgb {
    const fn lift(channel: u8) -> u8 {
        let value = channel as u16;
        let delta = (MAX_CHANNEL - value) * BRIGHTEN_NUMERATOR / BRIGHTEN_DENOMINATOR;
        (value + delta) as u8
    }
    rgb(lift(color.r), lift(color.g), lift(color.b))
}

/// Herdr app's default Catppuccin Mocha tokens (`herdr/src/app/state.rs`, `Palette::catppuccin`).
pub const CATPPUCCIN_PANEL_BG: Rgb = rgb(24, 24, 37);
pub const CATPPUCCIN_SURFACE0: Rgb = rgb(49, 50, 68);
pub const CATPPUCCIN_OVERLAY0: Rgb = rgb(108, 112, 134);
pub const CATPPUCCIN_SUBTEXT0: Rgb = rgb(166, 173, 200);
pub const CATPPUCCIN_TEXT: Rgb = rgb(205, 214, 244);
pub const CATPPUCCIN_RED: Rgb = rgb(243, 139, 168);
pub const CATPPUCCIN_GREEN: Rgb = rgb(166, 227, 161);
pub const CATPPUCCIN_YELLOW: Rgb = rgb(249, 226, 175);
pub const CATPPUCCIN_BLUE: Rgb = rgb(137, 180, 250);
pub const CATPPUCCIN_MAUVE: Rgb = rgb(203, 166, 247);
pub const CATPPUCCIN_TEAL: Rgb = rgb(148, 226, 213);
pub const CATPPUCCIN_PEACH: Rgb = rgb(250, 179, 135);
pub const CATPPUCCIN_ACCENT: Rgb = CATPPUCCIN_BLUE;
const CATPPUCCIN_BRIGHT_FOREGROUND: Rgb = brighten(CATPPUCCIN_TEXT);

/// Default viewer foreground/background/cursor colors aligned to Herdr's Catppuccin Mocha palette.
pub const FOREGROUND: Rgb = CATPPUCCIN_TEXT;
pub const BACKGROUND: Rgb = CATPPUCCIN_PANEL_BG;
pub const CURSOR_COLOR: Rgb = CATPPUCCIN_ACCENT;

/// Catppuccin Mocha 16-color ANSI palette aligned with Herdr's theme tokens.
const CATPPUCCIN_ANSI: [Rgb; 16] = [
    CATPPUCCIN_SURFACE0,
    CATPPUCCIN_RED,
    CATPPUCCIN_GREEN,
    CATPPUCCIN_YELLOW,
    CATPPUCCIN_BLUE,
    CATPPUCCIN_MAUVE,
    CATPPUCCIN_TEAL,
    CATPPUCCIN_SUBTEXT0,
    CATPPUCCIN_OVERLAY0,
    brighten(CATPPUCCIN_RED),
    brighten(CATPPUCCIN_GREEN),
    brighten(CATPPUCCIN_YELLOW),
    brighten(CATPPUCCIN_BLUE),
    brighten(CATPPUCCIN_MAUVE),
    brighten(CATPPUCCIN_TEAL),
    CATPPUCCIN_TEXT,
];

/// Legacy xterm default foreground, background, and 16-color ANSI palette.
const XTERM_FOREGROUND: Rgb = rgb(0xe5, 0xe5, 0xe5);
const XTERM_BACKGROUND: Rgb = rgb(0x14, 0x16, 0x1a);
const XTERM_BRIGHT_FOREGROUND: Rgb = rgb(0xff, 0xff, 0xff);
const XTERM_ANSI: [Rgb; 16] = [
    rgb(0x00, 0x00, 0x00),
    rgb(0xcd, 0x00, 0x00),
    rgb(0x00, 0xcd, 0x00),
    rgb(0xcd, 0xcd, 0x00),
    rgb(0x00, 0x00, 0xee),
    rgb(0xcd, 0x00, 0xcd),
    rgb(0x00, 0xcd, 0xcd),
    rgb(0xe5, 0xe5, 0xe5),
    rgb(0x7f, 0x7f, 0x7f),
    rgb(0xff, 0x00, 0x00),
    rgb(0x00, 0xff, 0x00),
    rgb(0xff, 0xff, 0x00),
    rgb(0x5c, 0x5c, 0xff),
    rgb(0xff, 0x00, 0xff),
    rgb(0x00, 0xff, 0xff),
    rgb(0xff, 0xff, 0xff),
];

/// Built-in terminal color palettes supported by the read-only viewer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerminalPalette {
    /// Herdr app's default Catppuccin Mocha palette.
    #[default]
    Catppuccin,
    /// Legacy xterm 16-color palette.
    XtermClassic,
}

impl TerminalPalette {
    #[must_use]
    pub const fn foreground(self) -> Rgb {
        match self {
            Self::Catppuccin => CATPPUCCIN_TEXT,
            Self::XtermClassic => XTERM_FOREGROUND,
        }
    }

    #[must_use]
    pub const fn background(self) -> Rgb {
        match self {
            Self::Catppuccin => CATPPUCCIN_PANEL_BG,
            Self::XtermClassic => XTERM_BACKGROUND,
        }
    }

    #[must_use]
    pub const fn bright_foreground(self) -> Rgb {
        match self {
            Self::Catppuccin => CATPPUCCIN_BRIGHT_FOREGROUND,
            Self::XtermClassic => XTERM_BRIGHT_FOREGROUND,
        }
    }

    #[must_use]
    pub const fn cursor_color(self) -> Rgb {
        match self {
            Self::Catppuccin => CATPPUCCIN_ACCENT,
            Self::XtermClassic => XTERM_FOREGROUND,
        }
    }

    #[must_use]
    pub const fn ansi(self) -> &'static [Rgb; 16] {
        match self {
            Self::Catppuccin => &CATPPUCCIN_ANSI,
            Self::XtermClassic => &XTERM_ANSI,
        }
    }

    /// Resolve a terminal color against this fixed palette. Palette changes a
    /// program requests (OSC 4/10/11) are not applied: the snapshot only uses
    /// the colors it names.
    #[must_use]
    pub fn color(self, color: AnsiColor, foreground: bool) -> Rgb {
        match color {
            AnsiColor::Spec(spec) => rgb(spec.r, spec.g, spec.b),
            AnsiColor::Indexed(index) => self.indexed(index),
            AnsiColor::Named(named) => self.named_color(named, foreground),
        }
    }

    /// Resolve an xterm 256-color index, using this palette for indices 0..16
    /// and the standard 6x6x6 cube and grayscale ramp for indices 16..=255.
    #[must_use]
    pub fn indexed(self, index: u8) -> Rgb {
        if index < CUBE_BASE {
            return self.ansi()[usize::from(index)];
        }
        if index >= GRAY_BASE {
            let level = GRAY_START + (index - GRAY_BASE) * GRAY_STEP;
            return rgb(level, level, level);
        }
        let cube = index - CUBE_BASE;
        let level = |value: u8| CUBE_LEVELS[usize::from(value % CUBE_SIDE)];
        rgb(
            level(cube / (CUBE_SIDE * CUBE_SIDE)),
            level(cube / CUBE_SIDE),
            level(cube),
        )
    }

    fn named_color(self, named: NamedColor, foreground: bool) -> Rgb {
        use NamedColor as N;
        let ansi = self.ansi();
        match named {
            N::Black => ansi[0],
            N::Red => ansi[1],
            N::Green => ansi[2],
            N::Yellow => ansi[3],
            N::Blue => ansi[4],
            N::Magenta => ansi[5],
            N::Cyan => ansi[6],
            N::White => ansi[7],
            N::LightBlack => ansi[8],
            N::LightRed => ansi[9],
            N::LightGreen => ansi[10],
            N::LightYellow => ansi[11],
            N::LightBlue => ansi[12],
            N::LightMagenta => ansi[13],
            N::LightCyan => ansi[14],
            N::LightWhite => ansi[15],
            N::Foreground => self.foreground(),
            N::Cursor => self.cursor_color(),
            N::Background => {
                if foreground {
                    self.foreground()
                } else {
                    self.background()
                }
            }
            N::DimBlack => dim(ansi[0]),
            N::DimRed => dim(ansi[1]),
            N::DimGreen => dim(ansi[2]),
            N::DimYellow => dim(ansi[3]),
            N::DimBlue => dim(ansi[4]),
            N::DimMagenta => dim(ansi[5]),
            N::DimCyan => dim(ansi[6]),
            N::DimWhite => dim(ansi[7]),
            N::LightForeground => self.bright_foreground(),
            N::DimForeground => dim(self.foreground()),
        }
    }
}

/// One rendered cell with its colors resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    /// The base character; a space for blank, hidden and spacer cells.
    pub ch: char,
    /// The whole grapheme cluster when the cell carries combining marks.
    pub cluster: Option<Box<str>>,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikeout: bool,
    /// The first cell of a double-width character.
    pub wide: bool,
    /// The second half of a wide character; nothing is drawn here.
    pub spacer: bool,
}

impl Cell {
    fn blank_with_palette(palette: TerminalPalette) -> Self {
        Self {
            ch: ' ',
            cluster: None,
            fg: palette.foreground(),
            bg: palette.background(),
            bold: false,
            italic: false,
            underline: false,
            strikeout: false,
            wide: false,
            spacer: false,
        }
    }

    #[cfg(test)]
    fn blank() -> Self {
        Self::blank_with_palette(TerminalPalette::default())
    }
}

/// A fixed, read-only grid of one visible-screen snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub columns: u16,
    pub rows: u16,
    /// Row-major, `columns * rows` cells.
    pub cells: Vec<Cell>,
    /// Visible cursor position as `(row, column)` within the grid, or `None`
    /// when hidden (for example via DECTCEM `CSI ?25l`) or out of bounds.
    pub cursor: Option<(u16, u16)>,
    /// Bytes or sides beyond the viewer's bounds were dropped.
    pub clipped: bool,
}

/// Fit the grid: the reported size when known, never fewer rows than the
/// snapshot has lines, always within `MIN_SIDE..=MAX_*`.
#[must_use]
pub fn fit(columns: u16, rows: u16, bytes: &[u8]) -> (u16, u16, bool) {
    let lines = bytes.split(|byte| *byte == b'\n').count();
    let rows = rows.max(u16::try_from(lines).unwrap_or(u16::MAX));
    let columns = if columns == 0 {
        DEFAULT_COLUMNS
    } else {
        columns
    };
    let clipped = columns > MAX_COLUMNS || rows > MAX_ROWS;
    (
        columns.clamp(MIN_SIDE, MAX_COLUMNS),
        rows.clamp(MIN_SIDE, MAX_ROWS),
        clipped,
    )
}

/// Drops every host-bound terminal event: replies meant for the child,
/// clipboard writes, titles, bells, notifications and close requests.
struct Inert;

impl SurfaceDelegate for Inert {
    fn wakeup(&self, _surface: SurfaceId) {}
}

impl Snapshot {
    /// Interpret at most `MAX_SNAPSHOT_BYTES` of `bytes` in a fresh terminal
    /// of the fitted size using the default Herdr Catppuccin palette and read
    /// back its visible cells.
    ///
    /// # Errors
    /// Returns librio's diagnostic when it cannot create the surface.
    pub fn parse(bytes: &[u8], columns: u16, rows: u16) -> Result<Self, String> {
        Self::parse_with_palette(bytes, columns, rows, TerminalPalette::default())
    }

    /// Interpret at most `MAX_SNAPSHOT_BYTES` of `bytes` in a fresh terminal
    /// of the fitted size using an explicit [`TerminalPalette`] and read back
    /// its visible cells.
    ///
    /// # Errors
    /// Returns librio's diagnostic when it cannot create the surface.
    pub fn parse_with_palette(
        bytes: &[u8],
        columns: u16,
        rows: u16,
        palette: TerminalPalette,
    ) -> Result<Self, String> {
        let bounded = &bytes[..bytes.len().min(MAX_SNAPSHOT_BYTES)];
        let (columns, rows, clipped_sides) = fit(columns, rows, bounded);
        let engine = Engine::new(Arc::new(Inert));
        let surface = engine
            .create_surface(&SurfaceDesc {
                cols: columns,
                rows,
                pixel_width: columns.saturating_mul(CELL_PIXEL_WIDTH),
                pixel_height: rows.saturating_mul(CELL_PIXEL_HEIGHT),
                scrollback: SCROLLBACK_LINES,
                ..SurfaceDesc::default()
            })
            .map_err(|error| error.to_string())?;
        surface.inject_output(bounded);
        surface.inject_output(SNAPSHOT_END);
        let mut state = RenderState::new(&surface);
        state.update();
        let width = usize::from(columns);
        let height = usize::from(rows);
        let mut cells = Vec::with_capacity(width * height);
        for line in 0..height {
            for column in 0..width {
                cells.push(read_cell(&state, line, column, palette));
            }
        }
        let cursor = state
            .cursor_visible()
            .then(|| {
                let (line, column) = state.cursor();
                let row = u16::try_from(line).ok()?;
                let col = u16::try_from(column).ok()?;
                (row < rows && col < columns).then_some((row, col))
            })
            .flatten();
        Ok(Self {
            columns,
            rows,
            cells,
            cursor,
            clipped: clipped_sides || bounded.len() < bytes.len(),
        })
    }

    #[must_use]
    pub fn cell(&self, row: u16, column: u16) -> Option<&Cell> {
        if row >= self.rows || column >= self.columns {
            return None;
        }
        self.cells
            .get(usize::from(row) * usize::from(self.columns) + usize::from(column))
    }

    /// One row's characters with trailing blanks trimmed.
    #[must_use]
    pub fn row_text(&self, row: u16) -> String {
        let mut text = String::new();
        for column in 0..self.columns {
            let Some(cell) = self.cell(row, column) else {
                break;
            };
            if cell.spacer {
                continue;
            }
            match &cell.cluster {
                Some(cluster) => text.push_str(cluster),
                None => text.push(cell.ch),
            }
        }
        text.truncate(text.trim_end().len());
        text
    }

    /// Every row's text, for the canvas fallback content and assistive technology.
    #[must_use]
    pub fn plain_text(&self) -> String {
        let mut rows: Vec<String> = (0..self.rows).map(|row| self.row_text(row)).collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows.join("\n")
    }
}

fn bold_bright_color(color: AnsiColor, flags: StyleFlags) -> AnsiColor {
    if !flags.contains(StyleFlags::BOLD) || flags.contains(StyleFlags::DIM) {
        return color;
    }
    match color {
        AnsiColor::Named(
            named @ (NamedColor::Black
            | NamedColor::Red
            | NamedColor::Green
            | NamedColor::Yellow
            | NamedColor::Blue
            | NamedColor::Magenta
            | NamedColor::Cyan
            | NamedColor::White),
        ) => AnsiColor::Named(named.to_light()),
        other => other,
    }
}

fn read_cell(state: &RenderState, line: usize, column: usize, palette: TerminalPalette) -> Cell {
    let Some(square) = state.square(line, column) else {
        return Cell::blank_with_palette(palette);
    };
    let style = state.style_at(line, column, square);
    let flags = style.flags;
    let wide = square.wide() as u8;
    let mut fg = palette.color(bold_bright_color(style.fg, flags), true);
    let mut bg = palette.color(style.bg, false);
    if flags.contains(StyleFlags::DIM) {
        fg = dim(fg);
    }
    if flags.contains(StyleFlags::INVERSE) {
        std::mem::swap(&mut fg, &mut bg);
    }
    let hidden = flags.contains(StyleFlags::HIDDEN);
    let spacer = matches!(wide, SPACER | LEADING_SPACER);
    let ch = match square.c() {
        _ if hidden || spacer => ' ',
        '\0' => ' ',
        ch if ch.is_control() => ' ',
        ch => ch,
    };
    let cluster = if hidden || spacer {
        None
    } else {
        state.cluster_of(square).map(|tail| {
            let mut text = String::with_capacity(4 * (1 + tail.len()));
            text.push(ch);
            text.extend(tail.iter().filter(|ch| !ch.is_control()));
            text.into_boxed_str()
        })
    };
    Cell {
        ch,
        cluster,
        fg,
        bg,
        bold: flags.contains(StyleFlags::BOLD),
        italic: flags.contains(StyleFlags::ITALIC),
        underline: flags.intersects(StyleFlags::ALL_UNDERLINES),
        strikeout: flags.contains(StyleFlags::STRIKEOUT),
        wide: wide == WIDE,
        spacer,
    }
}

/// Resolve a terminal color against Kiln's default fixed palette (Herdr Catppuccin Mocha).
/// Palette changes a program requests (OSC 4/10/11) are not applied: the snapshot only uses
/// the colors it names.
#[must_use]
pub fn color(color: AnsiColor, foreground: bool) -> Rgb {
    TerminalPalette::default().color(color, foreground)
}

/// xterm's 256-color table using Kiln's default palette for indices 0..16.
#[must_use]
pub fn indexed(index: u8) -> Rgb {
    TerminalPalette::default().indexed(index)
}

fn dim(color: Rgb) -> Rgb {
    let scale = |channel: u8| {
        u8::try_from(u16::from(channel) * DIM_NUMERATOR / DIM_DENOMINATOR).unwrap_or(channel)
    };
    rgb(scale(color.r), scale(color.g), scale(color.b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8], columns: u16, rows: u16) -> Snapshot {
        match Snapshot::parse(bytes, columns, rows) {
            Ok(snapshot) => snapshot,
            Err(error) => panic!("snapshot must parse: {error}"),
        }
    }

    fn parse_with_palette(
        bytes: &[u8],
        columns: u16,
        rows: u16,
        palette: TerminalPalette,
    ) -> Snapshot {
        match Snapshot::parse_with_palette(bytes, columns, rows, palette) {
            Ok(snapshot) => snapshot,
            Err(error) => panic!("snapshot must parse: {error}"),
        }
    }

    fn cell(snapshot: &Snapshot, row: u16, column: u16) -> &Cell {
        match snapshot.cell(row, column) {
            Some(cell) => cell,
            None => panic!("cell {row},{column} is outside the grid"),
        }
    }

    #[test]
    fn default_palette_matches_herdr_catppuccin_tokens() {
        assert_eq!(TerminalPalette::default(), TerminalPalette::Catppuccin);
        assert_eq!(FOREGROUND, rgb(205, 214, 244));
        assert_eq!(BACKGROUND, rgb(24, 24, 37));
        assert_eq!(CURSOR_COLOR, rgb(137, 180, 250));
        assert_eq!(CATPPUCCIN_PEACH, rgb(250, 179, 135));

        let cat = TerminalPalette::Catppuccin;
        assert_eq!(cat.foreground(), CATPPUCCIN_TEXT);
        assert_eq!(cat.background(), CATPPUCCIN_PANEL_BG);
        assert_eq!(cat.cursor_color(), CATPPUCCIN_ACCENT);
        assert_eq!(cat.ansi()[0], CATPPUCCIN_SURFACE0);
        assert_eq!(cat.ansi()[1], CATPPUCCIN_RED);
        assert_eq!(cat.ansi()[2], CATPPUCCIN_GREEN);
        assert_eq!(cat.ansi()[3], CATPPUCCIN_YELLOW);
        assert_eq!(cat.ansi()[4], CATPPUCCIN_BLUE);
        assert_eq!(cat.ansi()[5], CATPPUCCIN_MAUVE);
        assert_eq!(cat.ansi()[6], CATPPUCCIN_TEAL);
        assert_eq!(cat.ansi()[7], CATPPUCCIN_SUBTEXT0);
        assert_eq!(cat.ansi()[8], CATPPUCCIN_OVERLAY0);
        assert_eq!(cat.ansi()[15], CATPPUCCIN_TEXT);

        for index in 0..8 {
            assert_ne!(
                cat.ansi()[index],
                cat.ansi()[index + 8],
                "bright ANSI slot {} should stay distinct from normal slot {index}",
                index + 8
            );
        }
    }

    #[test]
    fn palette_presets_switch_named_and_low_indexed_colors_without_changing_cube() {
        let input = b"\x1b[31mR\x1b[38;5;2mG\x1b[38;5;21mB\x1b[0m";
        let cat = parse_with_palette(input, 10, 2, TerminalPalette::Catppuccin);
        let xterm = parse_with_palette(input, 10, 2, TerminalPalette::XtermClassic);

        assert_eq!(cell(&cat, 0, 0).fg, CATPPUCCIN_RED);
        assert_eq!(cell(&cat, 0, 0).bg, CATPPUCCIN_PANEL_BG);
        assert_eq!(cell(&cat, 0, 1).fg, CATPPUCCIN_GREEN);
        assert_eq!(cell(&cat, 0, 2).fg, rgb(0, 0, 255));

        assert_eq!(cell(&xterm, 0, 0).fg, XTERM_ANSI[1]);
        assert_eq!(cell(&xterm, 0, 0).bg, XTERM_BACKGROUND);
        assert_eq!(cell(&xterm, 0, 1).fg, XTERM_ANSI[2]);
        assert_eq!(cell(&xterm, 0, 2).fg, rgb(0, 0, 255));
        assert_eq!(
            cell(&xterm, 0, 5),
            &Cell::blank_with_palette(TerminalPalette::XtermClassic)
        );
    }

    // r[verify kiln.sdlc.herdr_viewer.scenario.view]
    #[test]
    fn colored_cells_keep_sgr_colors_and_attributes() {
        let snapshot = parse(
            b"\x1b[31mred\x1b[0m \x1b[1;38;2;1;2;3;48;5;21mrgb\x1b[0m\r\n\x1b[7minv\x1b[0m",
            20,
            2,
        );
        assert_eq!(snapshot.row_text(0), "red rgb");
        assert_eq!(snapshot.row_text(1), "inv");
        assert_eq!(cell(&snapshot, 0, 0).fg, CATPPUCCIN_ANSI[1]);
        assert_eq!(cell(&snapshot, 0, 0).bg, BACKGROUND);
        let rgb_cell = cell(&snapshot, 0, 4);
        assert_eq!(rgb_cell.fg, rgb(1, 2, 3));
        assert_eq!(rgb_cell.bg, indexed(21));
        assert!(rgb_cell.bold);
        let inverse = cell(&snapshot, 1, 0);
        assert_eq!((inverse.fg, inverse.bg), (BACKGROUND, FOREGROUND));
        assert_eq!(cell(&snapshot, 1, 5), &Cell::blank());
    }

    #[test]
    fn sgr_bold_bright_dim_styles_and_hidden_are_preserved() {
        let snapshot = parse(
            concat!(
                "\x1b[1;31mB\x1b[0m",
                "\x1b[91mL\x1b[0m",
                "\x1b[2;32mD\x1b[0m",
                "\x1b[1;2;31mM\x1b[0m",
                "\x1b[3;4;9mS\x1b[0m",
                "\x1b[8mH\x1b[0m",
            )
            .as_bytes(),
            20,
            2,
        );

        let bold_red = cell(&snapshot, 0, 0);
        assert!(bold_red.bold);
        assert_eq!(bold_red.fg, CATPPUCCIN_ANSI[9]);

        let bright_red = cell(&snapshot, 0, 1);
        assert!(!bright_red.bold);
        assert_eq!(bright_red.fg, CATPPUCCIN_ANSI[9]);

        let dim_green = cell(&snapshot, 0, 2);
        assert_eq!(dim_green.fg, dim(CATPPUCCIN_GREEN));

        let bold_dim_red = cell(&snapshot, 0, 3);
        assert!(bold_dim_red.bold);
        assert_eq!(
            bold_dim_red.fg,
            dim(CATPPUCCIN_RED),
            "dim takes precedence over bold-bright"
        );

        let styled = cell(&snapshot, 0, 4);
        assert!(styled.italic);
        assert!(styled.underline);
        assert!(styled.strikeout);

        let hidden = cell(&snapshot, 0, 5);
        assert_eq!(hidden.ch, ' ');
        assert_eq!(hidden.cluster, None);
    }

    #[test]
    fn cursor_tracks_visible_position_and_hides_under_dectcem() {
        let typed = parse(b"hello", 10, 3);
        assert_eq!(typed.cursor, Some((0, 5)));

        let moved = parse(b"\x1b[2;4Hx", 10, 3);
        assert_eq!(moved.cursor, Some((1, 4)));

        let hidden = parse(b"hello\x1b[?25l", 10, 3);
        assert_eq!(hidden.cursor, None);

        let reshown = parse(b"\x1b[?25lhi\x1b[?25h", 10, 3);
        assert_eq!(reshown.cursor, Some((0, 2)));

        let wide_cursor = parse("界".as_bytes(), 10, 2);
        assert_eq!(wide_cursor.cursor, Some((0, 2)));
    }

    // r[verify kiln.sdlc.herdr_viewer.scenario.inert]
    #[test]
    fn markup_and_script_text_stay_literal_cells() {
        let hostile = b"<script>alert(1)</script>\r\n<img src=x onerror=alert(2)>&amp;";
        let snapshot = parse(hostile, 40, 2);
        assert_eq!(snapshot.row_text(0), "<script>alert(1)</script>");
        assert_eq!(snapshot.row_text(1), "<img src=x onerror=alert(2)>&amp;");
        assert_eq!(cell(&snapshot, 0, 0).ch, '<');
        assert_eq!(
            snapshot.plain_text(),
            "<script>alert(1)</script>\n<img src=x onerror=alert(2)>&amp;"
        );
    }

    // r[verify kiln.sdlc.herdr_viewer.scenario.inert]
    #[test]
    fn unsupported_and_osc7501_sequences_have_no_effect_outside_the_grid() {
        let hostile = concat!(
            "\x1b]0;stolen title\x07",
            "\x1b]52;c;aGVsbG8=\x07",
            "\x1b]9;popup body\x07",
            "\x1b]777;notify;title;body\x07",
            "\x1b]7501;v=1;state=blocked;detail=secret_payload\x07",
            "\x1b]7501;v=1;state=working;kind=agent\x1b\\",
            "\x1b]8;;https://example.invalid/\x07link\x1b]8;;\x07",
            "\x1b[c\x1b[6n\x1b[>c",
            "\x1b]4;1;rgb:00/00/ff\x07",
            "\x1b]10;rgb:ff/00/00\x07",
            "\x1b]11;rgb:ff/ff/ff\x07",
            "\x1bPq#0;2;0;0;0#0~~@@vv@@~~$-\x1b\\",
            "\x1b_Ga=T,f=100;AAAA\x1b\\",
            "\x07",
            "\x1b[31mafter\x1b[0m",
        );
        let snapshot = parse(hostile.as_bytes(), 30, 2);
        assert_eq!(snapshot.row_text(0), "linkafter");
        assert_eq!(snapshot.row_text(1), "");
        assert!(!snapshot.plain_text().contains("7501"));
        assert!(!snapshot.plain_text().contains("secret_payload"));
        assert!(!snapshot.plain_text().contains("stolen title"));
        assert_eq!(
            cell(&snapshot, 0, 4).fg,
            CATPPUCCIN_ANSI[1],
            "OSC 4/10/11 palette changes are not applied"
        );
        assert_eq!(cell(&snapshot, 0, 4).bg, BACKGROUND);
        assert!(!snapshot.clipped);
    }

    #[test]
    fn open_sequences_and_synchronized_updates_cannot_blank_the_grid() {
        let snapshot = parse(b"\x1b[?2026hshown", 10, 2);
        assert_eq!(snapshot.row_text(0), "shown");
        let unterminated = parse(b"kept\x1b]0;never ends", 10, 2);
        assert_eq!(unterminated.row_text(0), "kept");
        let unterminated_osc7501 = parse(b"safe\x1b]7501;v=1;state=blocked", 10, 2);
        assert_eq!(unterminated_osc7501.row_text(0), "safe");
    }

    #[test]
    fn oversized_snapshots_are_clipped_to_bounds() {
        let mut bytes = b"top".to_vec();
        bytes.resize(MAX_SNAPSHOT_BYTES + 1_024, b'x');
        let snapshot = parse(&bytes, MAX_COLUMNS + 100, MAX_ROWS + 100);
        assert!(snapshot.clipped);
        assert_eq!((snapshot.columns, snapshot.rows), (MAX_COLUMNS, MAX_ROWS));
        assert_eq!(
            snapshot.cells.len(),
            usize::from(MAX_COLUMNS) * usize::from(MAX_ROWS)
        );
        assert!(snapshot.cell(MAX_ROWS, 0).is_none());
        assert!(snapshot.cell(0, MAX_COLUMNS).is_none());
        let interpreted: usize = (0..snapshot.rows)
            .map(|row| snapshot.row_text(row).len())
            .sum();
        assert_eq!(interpreted, MAX_SNAPSHOT_BYTES);

        let lines = "row\r\n".repeat(usize::from(MAX_ROWS) + 10);
        let tall = parse(lines.as_bytes(), 10, 4);
        assert!(tall.clipped);
        assert_eq!(tall.rows, MAX_ROWS);
    }

    #[test]
    fn grid_fits_reported_size_and_preserves_wide_and_combining_clusters() {
        assert_eq!(fit(120, 40, b"a\r\nb"), (120, 40, false));
        assert_eq!(fit(0, 0, b"a\r\nb\r\nc"), (DEFAULT_COLUMNS, 3, false));
        assert_eq!(fit(1, 1, b""), (MIN_SIDE, MIN_SIDE, false));
        assert_eq!(fit(120, 2, b"1\n2\n3\n4"), (120, 4, false));

        let wide = parse("界x".as_bytes(), 10, 2);
        assert!(cell(&wide, 0, 0).wide);
        assert!(!cell(&wide, 0, 0).spacer);
        assert!(!cell(&wide, 0, 1).wide);
        assert!(cell(&wide, 0, 1).spacer);
        assert_eq!(cell(&wide, 0, 1).ch, ' ');
        assert_eq!(cell(&wide, 0, 2).ch, 'x');
        assert_eq!(wide.row_text(0), "界x");

        let combining = parse("e\u{0301}!".as_bytes(), 10, 2);
        assert_eq!(cell(&combining, 0, 0).ch, 'e');
        assert_eq!(cell(&combining, 0, 0).cluster.as_deref(), Some("e\u{0301}"));
        assert_eq!(combining.row_text(0), "e\u{0301}!");
    }

    #[test]
    fn indexed_colors_follow_palette_and_xterm_cube_grayscale_table() {
        assert_eq!(indexed(0), CATPPUCCIN_ANSI[0]);
        assert_eq!(indexed(1), CATPPUCCIN_ANSI[1]);
        assert_eq!(indexed(15), CATPPUCCIN_ANSI[15]);
        assert_eq!(TerminalPalette::XtermClassic.indexed(1), XTERM_ANSI[1]);
        assert_eq!(indexed(16), rgb(0, 0, 0));
        assert_eq!(indexed(21), rgb(0, 0, 255));
        assert_eq!(indexed(196), rgb(255, 0, 0));
        assert_eq!(indexed(231), rgb(255, 255, 255));
        assert_eq!(indexed(232), rgb(8, 8, 8));
        assert_eq!(indexed(255), rgb(238, 238, 238));
        assert_eq!(TerminalPalette::XtermClassic.indexed(21), indexed(21));
        assert_eq!(TerminalPalette::XtermClassic.indexed(255), indexed(255));
    }
}
