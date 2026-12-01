#![forbid(unsafe_code)]
//! Stateful, panic-free, bounded Rio VT terminal engine for Kiln desktop and
//! fleet terminal views.
//!
//! Wraps `librio` with `default-features = false` (no PTY, no image decode),
//! drops all host-bound terminal side effects through an inert delegate, and
//! resolves cell colors against Herdr's Catppuccin Mocha palette.

use std::fmt;
use std::sync::Arc;

use librio::{
    AnsiColor, Engine, NamedColor, RenderState, StyleFlags, Surface, SurfaceDelegate, SurfaceDesc,
    SurfaceId,
};

/// Largest HTTP capture snapshot interpreted at once.
pub const MAX_SNAPSHOT_BYTES: usize = 64 * 1_024;
/// Maximum terminal columns accepted by [`RioTerminal`].
pub const MAX_COLUMNS: u16 = 500;
/// Maximum terminal rows accepted by [`RioTerminal`].
pub const MAX_ROWS: u16 = 500;
/// `librio` rejects dimensions smaller than two cells.
pub const MIN_SIDE: u16 = 2;
/// Default width when `cols == 0` is requested.
pub const DEFAULT_COLUMNS: u16 = 80;
/// Default height when `rows == 0` is requested.
pub const DEFAULT_ROWS: u16 = 24;
/// Upper bound on retained scrollback lines.
pub const MAX_SCROLLBACK_LINES: usize = 50_000;

/// Nominal cell pixels reported to the terminal (only for pixel-size queries).
const CELL_PIXEL_WIDTH: u16 = 8;
const CELL_PIXEL_HEIGHT: u16 = 16;

/// CAN aborts any open escape sequence left by a clipped snapshot; then end any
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

const fn brighten(color: [u8; 3]) -> [u8; 3] {
    const fn lift(channel: u8) -> u8 {
        let value = channel as u16;
        let delta = (MAX_CHANNEL - value) * BRIGHTEN_NUMERATOR / BRIGHTEN_DENOMINATOR;
        (value + delta) as u8
    }
    [lift(color[0]), lift(color[1]), lift(color[2])]
}

/// Herdr Catppuccin Mocha default background (`#11111B`).
pub const DEFAULT_BG: [u8; 3] = [0x11, 0x11, 0x1B];
/// Herdr Catppuccin Mocha default foreground (`#CDD6F4`).
pub const DEFAULT_FG: [u8; 3] = [0xCD, 0xD6, 0xF4];

pub const CATPPUCCIN_SURFACE0: [u8; 3] = [49, 50, 68];
pub const CATPPUCCIN_OVERLAY0: [u8; 3] = [108, 112, 134];
pub const CATPPUCCIN_SUBTEXT0: [u8; 3] = [166, 173, 200];
pub const CATPPUCCIN_TEXT: [u8; 3] = DEFAULT_FG;
pub const CATPPUCCIN_RED: [u8; 3] = [243, 139, 168];
pub const CATPPUCCIN_GREEN: [u8; 3] = [166, 227, 161];
pub const CATPPUCCIN_YELLOW: [u8; 3] = [249, 226, 175];
pub const CATPPUCCIN_BLUE: [u8; 3] = [137, 180, 250];
pub const CATPPUCCIN_MAUVE: [u8; 3] = [203, 166, 247];
pub const CATPPUCCIN_TEAL: [u8; 3] = [148, 226, 213];
pub const CATPPUCCIN_CURSOR: [u8; 3] = CATPPUCCIN_BLUE;
const CATPPUCCIN_BRIGHT_FOREGROUND: [u8; 3] = brighten(CATPPUCCIN_TEXT);

/// Catppuccin Mocha 16-color ANSI palette aligned with Herdr's theme tokens.
pub const CATPPUCCIN_ANSI: [[u8; 3]; 16] = [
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

/// One rendered terminal cell with resolved RGB colors and text attributes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridCell {
    pub text: String,
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub wide: bool,
    pub wide_spacer: bool,
}

impl GridCell {
    fn blank() -> Self {
        Self {
            text: String::from(" "),
            fg: DEFAULT_FG,
            bg: DEFAULT_BG,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            strikethrough: false,
            wide: false,
            wide_spacer: false,
        }
    }
}

/// Cursor position and visibility inside a [`TerminalGrid`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorState {
    pub col: u16,
    pub row: u16,
    pub visible: bool,
}

/// Snapshot of the currently visible viewport cells and cursor state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalGrid {
    pub columns: u16,
    pub rows: u16,
    pub cells: Vec<GridCell>,
    pub cursor: Option<CursorState>,
    pub default_fg: [u8; 3],
    pub default_bg: [u8; 3],
}

impl TerminalGrid {
    /// Return the cell at `(row, col)` if within the viewport bounds.
    #[must_use]
    pub fn cell(&self, row: u16, col: u16) -> Option<&GridCell> {
        if row >= self.rows || col >= self.columns {
            return None;
        }
        self.cells
            .get(usize::from(row) * usize::from(self.columns) + usize::from(col))
    }

    /// Plain text of one row with trailing spaces trimmed.
    #[must_use]
    pub fn row_text(&self, row: u16) -> String {
        let mut text = String::new();
        for col in 0..self.columns {
            let Some(cell) = self.cell(row, col) else {
                break;
            };
            if cell.wide_spacer {
                continue;
            }
            text.push_str(&cell.text);
        }
        text.truncate(text.trim_end().len());
        text
    }

    /// Plain text across every non-empty trailing row, joined by newlines.
    #[must_use]
    pub fn plain_text(&self) -> String {
        let mut rows: Vec<String> = (0..self.rows).map(|row| self.row_text(row)).collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows.join("\n")
    }
}

/// Drops every host-bound terminal event: replies meant for the child,
/// clipboard writes, titles, bells, notifications, and close requests.
struct Inert;

impl SurfaceDelegate for Inert {
    fn wakeup(&self, _surface: SurfaceId) {}
}

/// Stateful, bounded Rio VT terminal engine supporting incremental streaming
/// output as well as clean HTTP capture snapshot resets.
pub struct RioTerminal {
    engine: Engine,
    surface: Surface,
    render_state: RenderState,
    cols: u16,
    rows: u16,
    scrollback_lines: usize,
}

impl fmt::Debug for RioTerminal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RioTerminal")
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .field("scrollback_lines", &self.scrollback_lines)
            .finish_non_exhaustive()
    }
}

impl RioTerminal {
    /// Create a new stateful Rio terminal surface with bounded dimensions and
    /// scrollback history.
    ///
    /// # Errors
    /// Returns `librio`'s diagnostic when it cannot initialize the surface.
    pub fn new(cols: u16, rows: u16, scrollback_lines: usize) -> Result<Self, String> {
        let cols = clamp_cols(cols);
        let rows = clamp_rows(rows);
        let scrollback_lines = scrollback_lines.min(MAX_SCROLLBACK_LINES);
        let engine = Engine::new(Arc::new(Inert));
        let surface = create_surface(&engine, cols, rows, scrollback_lines)?;
        let render_state = RenderState::new(&surface);
        Ok(Self {
            engine,
            surface,
            render_state,
            cols,
            rows,
            scrollback_lines,
        })
    }

    /// Feed live streaming raw VT/ANSI bytes incrementally while preserving
    /// full VT state, alt screen, cursor, and scrollback.
    pub fn feed(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.surface.inject_output(bytes);
    }

    /// Reset VT state onto a clean surface and feed a bounded HTTP capture
    /// snapshot, appending `CAN` + sync-update end so truncated sequences never
    /// leave the grid unreadable.
    pub fn reset_and_feed_snapshot(&mut self, bytes: &[u8], cols: u16, rows: u16) {
        let bounded = bytes
            .get(..bytes.len().min(MAX_SNAPSHOT_BYTES))
            .unwrap_or(bytes);
        let (fitted_cols, fitted_rows) = fit_snapshot(cols, rows, bounded);
        if let Ok(surface) = create_surface(
            &self.engine,
            fitted_cols,
            fitted_rows,
            self.scrollback_lines,
        ) {
            self.surface = surface;
            self.render_state = RenderState::new(&self.surface);
            self.cols = fitted_cols;
            self.rows = fitted_rows;
        } else {
            self.resize(fitted_cols, fitted_rows);
            self.surface.inject_output(b"\x1bc");
        }
        self.surface.inject_output(bounded);
        self.surface.inject_output(SNAPSHOT_END);
    }

    /// Resize the terminal grid, clamping sides to `MIN_SIDE..=MAX_*`.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = clamp_cols(cols);
        let rows = clamp_rows(rows);
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.surface.resize(
            cols,
            rows,
            cols.saturating_mul(CELL_PIXEL_WIDTH),
            rows.saturating_mul(CELL_PIXEL_HEIGHT),
        );
    }

    /// Scroll the display viewport relative to the current offset (`delta > 0`
    /// scrolls up into history; `delta < 0` scrolls down toward live output).
    pub fn scroll_display(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        self.surface.scroll(delta);
    }

    /// Scroll the display viewport back to the bottom (live output).
    pub fn scroll_to_bottom(&mut self) {
        self.render_state.update();
        let offset = self.render_state.display_offset();
        if offset > 0 {
            let step = i32::try_from(offset.min(i32::MAX as usize)).unwrap_or(i32::MAX);
            self.surface.scroll(-step);
        }
    }

    /// Current viewport column count.
    #[must_use]
    pub const fn columns(&self) -> u16 {
        self.cols
    }

    /// Current viewport row count.
    #[must_use]
    pub const fn rows(&self) -> u16 {
        self.rows
    }

    /// Number of lines currently stored in the scrollback ring.
    #[must_use]
    pub fn history_size(&self) -> usize {
        self.surface.history_size()
    }

    /// Current scroll offset above the bottom of the screen (0 means at bottom).
    #[must_use]
    pub fn display_offset(&mut self) -> usize {
        self.render_state.update();
        self.render_state.display_offset()
    }

    /// Capture a row-major [`TerminalGrid`] of the current visible viewport.
    pub fn snapshot(&mut self) -> TerminalGrid {
        self.render_state.update();
        let width = usize::from(self.cols);
        let height = usize::from(self.rows);
        let mut cells = Vec::with_capacity(width * height);
        for line in 0..height {
            for column in 0..width {
                cells.push(read_cell(&self.render_state, line, column));
            }
        }
        let cursor = self
            .render_state
            .cursor_visible()
            .then(|| {
                let (line, column) = self.render_state.cursor();
                let row = u16::try_from(line).ok()?;
                let col = u16::try_from(column).ok()?;
                (row < self.rows && col < self.cols).then_some(CursorState {
                    col,
                    row,
                    visible: true,
                })
            })
            .flatten();

        TerminalGrid {
            columns: self.cols,
            rows: self.rows,
            cells,
            cursor,
            default_fg: DEFAULT_FG,
            default_bg: DEFAULT_BG,
        }
    }
}

fn create_surface(
    engine: &Engine,
    cols: u16,
    rows: u16,
    scrollback: usize,
) -> Result<Surface, String> {
    engine
        .create_surface(&SurfaceDesc {
            cols,
            rows,
            pixel_width: cols.saturating_mul(CELL_PIXEL_WIDTH),
            pixel_height: rows.saturating_mul(CELL_PIXEL_HEIGHT),
            scrollback,
            ..SurfaceDesc::default()
        })
        .map_err(|error| error.to_string())
}

fn clamp_cols(cols: u16) -> u16 {
    let cols = if cols == 0 { DEFAULT_COLUMNS } else { cols };
    cols.clamp(MIN_SIDE, MAX_COLUMNS)
}

fn clamp_rows(rows: u16) -> u16 {
    let rows = if rows == 0 { DEFAULT_ROWS } else { rows };
    rows.clamp(MIN_SIDE, MAX_ROWS)
}

fn fit_snapshot(cols: u16, rows: u16, bytes: &[u8]) -> (u16, u16) {
    let lines = bytes.split(|byte| *byte == b'\n').count();
    let fitted_rows = rows.max(u16::try_from(lines).unwrap_or(u16::MAX));
    (clamp_cols(cols), fitted_rows.clamp(MIN_SIDE, MAX_ROWS))
}

/// Resolve an xterm 256-color index using Catppuccin Mocha for `0..16` and the
/// standard 6x6x6 cube and grayscale ramp for `16..=255`.
#[must_use]
pub fn indexed_color(index: u8) -> [u8; 3] {
    if index < CUBE_BASE {
        return CATPPUCCIN_ANSI
            .get(usize::from(index))
            .copied()
            .unwrap_or(DEFAULT_FG);
    }
    if index >= GRAY_BASE {
        let level = GRAY_START + (index - GRAY_BASE) * GRAY_STEP;
        return [level, level, level];
    }
    let cube = index - CUBE_BASE;
    let level = |value: u8| {
        CUBE_LEVELS
            .get(usize::from(value % CUBE_SIDE))
            .copied()
            .unwrap_or(0)
    };
    [
        level(cube / (CUBE_SIDE * CUBE_SIDE)),
        level(cube / CUBE_SIDE),
        level(cube),
    ]
}

/// Resolve a `librio` `AnsiColor` against the fixed Catppuccin Mocha palette.
#[must_use]
pub fn resolve_color(color: AnsiColor, foreground: bool) -> [u8; 3] {
    match color {
        AnsiColor::Spec(spec) => [spec.r, spec.g, spec.b],
        AnsiColor::Indexed(index) => indexed_color(index),
        AnsiColor::Named(named) => named_color(named, foreground),
    }
}

fn named_color(named: NamedColor, foreground: bool) -> [u8; 3] {
    use NamedColor as N;
    match named {
        N::Black => CATPPUCCIN_ANSI[0],
        N::Red => CATPPUCCIN_ANSI[1],
        N::Green => CATPPUCCIN_ANSI[2],
        N::Yellow => CATPPUCCIN_ANSI[3],
        N::Blue => CATPPUCCIN_ANSI[4],
        N::Magenta => CATPPUCCIN_ANSI[5],
        N::Cyan => CATPPUCCIN_ANSI[6],
        N::White => CATPPUCCIN_ANSI[7],
        N::LightBlack => CATPPUCCIN_ANSI[8],
        N::LightRed => CATPPUCCIN_ANSI[9],
        N::LightGreen => CATPPUCCIN_ANSI[10],
        N::LightYellow => CATPPUCCIN_ANSI[11],
        N::LightBlue => CATPPUCCIN_ANSI[12],
        N::LightMagenta => CATPPUCCIN_ANSI[13],
        N::LightCyan => CATPPUCCIN_ANSI[14],
        N::LightWhite => CATPPUCCIN_ANSI[15],
        N::Foreground => DEFAULT_FG,
        N::Cursor => CATPPUCCIN_CURSOR,
        N::Background => {
            if foreground {
                DEFAULT_FG
            } else {
                DEFAULT_BG
            }
        }
        N::DimBlack => dim_color(CATPPUCCIN_ANSI[0]),
        N::DimRed => dim_color(CATPPUCCIN_ANSI[1]),
        N::DimGreen => dim_color(CATPPUCCIN_ANSI[2]),
        N::DimYellow => dim_color(CATPPUCCIN_ANSI[3]),
        N::DimBlue => dim_color(CATPPUCCIN_ANSI[4]),
        N::DimMagenta => dim_color(CATPPUCCIN_ANSI[5]),
        N::DimCyan => dim_color(CATPPUCCIN_ANSI[6]),
        N::DimWhite => dim_color(CATPPUCCIN_ANSI[7]),
        N::LightForeground => CATPPUCCIN_BRIGHT_FOREGROUND,
        N::DimForeground => dim_color(DEFAULT_FG),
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

fn dim_color(color: [u8; 3]) -> [u8; 3] {
    let scale = |channel: u8| {
        u8::try_from(u16::from(channel) * DIM_NUMERATOR / DIM_DENOMINATOR).unwrap_or(channel)
    };
    [scale(color[0]), scale(color[1]), scale(color[2])]
}

fn read_cell(state: &RenderState, line: usize, column: usize) -> GridCell {
    let Some(square) = state.square(line, column) else {
        return GridCell::blank();
    };
    let style = state.style_at(line, column, square);
    let flags = style.flags;
    let wide_flag = square.wide() as u8;
    let is_dim = flags.contains(StyleFlags::DIM);
    let mut fg = resolve_color(bold_bright_color(style.fg, flags), true);
    let mut bg = resolve_color(style.bg, false);
    if is_dim {
        fg = dim_color(fg);
    }
    if flags.contains(StyleFlags::INVERSE) {
        std::mem::swap(&mut fg, &mut bg);
    }
    let hidden = flags.contains(StyleFlags::HIDDEN);
    let wide_spacer = matches!(wide_flag, SPACER | LEADING_SPACER);
    let ch = match square.c() {
        _ if hidden || wide_spacer => ' ',
        '\0' => ' ',
        ch if ch.is_control() => ' ',
        ch => ch,
    };
    let text = if hidden || wide_spacer {
        String::from(" ")
    } else if let Some(tail) = state.cluster_of(square) {
        let mut cluster = String::with_capacity(4 * (1 + tail.len()));
        cluster.push(ch);
        cluster.extend(tail.iter().filter(|c| !c.is_control()));
        cluster
    } else {
        let mut buf = [0_u8; 4];
        String::from(ch.encode_utf8(&mut buf))
    };

    GridCell {
        text,
        fg,
        bg,
        bold: flags.contains(StyleFlags::BOLD),
        dim: is_dim,
        italic: flags.contains(StyleFlags::ITALIC),
        underline: flags.intersects(StyleFlags::ALL_UNDERLINES),
        strikethrough: flags.contains(StyleFlags::STRIKEOUT),
        wide: wide_flag == WIDE,
        wide_spacer,
    }
}

#[cfg(test)]
#[allow(clippy::panic)]
mod tests {
    use super::*;

    fn new_term(cols: u16, rows: u16, scrollback: usize) -> RioTerminal {
        match RioTerminal::new(cols, rows, scrollback) {
            Ok(term) => term,
            Err(err) => panic!("RioTerminal::new({cols}, {rows}, {scrollback}) failed: {err}"),
        }
    }

    fn cell(grid: &TerminalGrid, row: u16, col: u16) -> &GridCell {
        match grid.cell(row, col) {
            Some(c) => c,
            None => panic!("cell ({row}, {col}) out of bounds"),
        }
    }

    #[test]
    fn incremental_feed_preserves_state_and_split_escape_sequences() {
        let mut term = new_term(20, 4, 100);
        term.feed(b"\x1b[31m");
        term.feed(b"red");
        // Split a 24-bit SGR sequence across two feed() calls.
        term.feed(b"\x1b[38;2;10;");
        term.feed(b"20;30m!");
        let grid = term.snapshot();
        assert_eq!(grid.row_text(0), "red!");
        assert_eq!(cell(&grid, 0, 0).fg, CATPPUCCIN_RED);
        assert_eq!(cell(&grid, 0, 3).fg, [10, 20, 30]);
        assert_eq!(
            grid.cursor,
            Some(CursorState {
                col: 4,
                row: 0,
                visible: true,
            })
        );
    }

    #[test]
    fn alt_screen_and_scrollback_work_across_feeds() {
        let mut term = new_term(20, 3, 50);
        term.feed(b"line1\r\nline2\r\nline3\r\nline4\r\nline5");
        assert!(term.history_size() >= 2);
        let bottom = term.snapshot();
        assert_eq!(bottom.row_text(0), "line3");
        assert_eq!(bottom.row_text(2), "line5");

        term.scroll_display(2);
        assert_eq!(term.display_offset(), 2);
        let scrolled = term.snapshot();
        assert_eq!(scrolled.row_text(0), "line1");
        assert_eq!(scrolled.cursor, None);

        term.scroll_to_bottom();
        assert_eq!(term.display_offset(), 0);
        let back = term.snapshot();
        assert_eq!(back.row_text(2), "line5");
        assert!(back.cursor.is_some());

        // Enter alt screen, home cursor, write, then exit back to primary screen.
        term.feed(b"\x1b[?1049h\x1b[HALT");
        assert_eq!(term.snapshot().row_text(0), "ALT");
        term.feed(b"\x1b[?1049l");
        assert_eq!(term.snapshot().row_text(2), "line5");
    }

    #[test]
    fn reset_and_feed_snapshot_resets_state_and_handles_sync_update() {
        let mut term = new_term(20, 4, 50);
        term.feed(b"\x1b[?25l\x1b[31mstale");
        term.reset_and_feed_snapshot(b"\x1b[?2026hfresh\x1b]0;unterminated", 12, 3);
        let grid = term.snapshot();
        assert_eq!(grid.columns, 12);
        assert_eq!(grid.rows, 3);
        assert_eq!(grid.row_text(0), "fresh");
        assert_eq!(cell(&grid, 0, 0).fg, DEFAULT_FG);
        assert_eq!(
            grid.cursor,
            Some(CursorState {
                col: 5,
                row: 0,
                visible: true,
            })
        );
    }

    #[test]
    fn resize_updates_grid_dimensions_and_clamps_bounds() {
        let mut term = new_term(10, 4, 10);
        term.feed(b"hello");
        term.resize(15, 6);
        let grid = term.snapshot();
        assert_eq!((grid.columns, grid.rows), (15, 6));
        assert_eq!(grid.cells.len(), 15 * 6);
        assert_eq!(grid.row_text(0), "hello");

        term.resize(1, 999);
        assert_eq!((term.columns(), term.rows()), (MIN_SIDE, MAX_ROWS));
    }

    #[test]
    fn colors_attributes_bold_bright_256_and_truecolor_match_catppuccin() {
        let mut term = new_term(20, 2, 0);
        term.feed(
            concat!(
                "\x1b[1;31mB\x1b[0m",
                "\x1b[2;32mD\x1b[0m",
                "\x1b[3;4;9mS\x1b[0m",
                "\x1b[38;5;21;48;2;1;2;3mX\x1b[0m",
                "\x1b[7mI\x1b[0m",
            )
            .as_bytes(),
        );
        let grid = term.snapshot();
        assert_eq!(grid.default_bg, [0x11, 0x11, 0x1B]);
        assert_eq!(grid.default_fg, [0xCD, 0xD6, 0xF4]);

        let bold_red = cell(&grid, 0, 0);
        assert!(bold_red.bold);
        assert_eq!(bold_red.fg, CATPPUCCIN_ANSI[9]);

        let dim_green = cell(&grid, 0, 1);
        assert!(dim_green.dim);
        assert_eq!(dim_green.fg, dim_color(CATPPUCCIN_GREEN));

        let styled = cell(&grid, 0, 2);
        assert!(styled.italic);
        assert!(styled.underline);
        assert!(styled.strikethrough);

        let rgb = cell(&grid, 0, 3);
        assert_eq!(rgb.fg, [0, 0, 255]);
        assert_eq!(rgb.bg, [1, 2, 3]);

        let inv = cell(&grid, 0, 4);
        assert_eq!(inv.fg, DEFAULT_BG);
        assert_eq!(inv.bg, DEFAULT_FG);

        assert_eq!(indexed_color(0), CATPPUCCIN_ANSI[0]);
        assert_eq!(indexed_color(16), [0, 0, 0]);
        assert_eq!(indexed_color(196), [255, 0, 0]);
        assert_eq!(indexed_color(232), [8, 8, 8]);
        assert_eq!(indexed_color(255), [238, 238, 238]);
    }

    #[test]
    fn wide_graphemes_combining_clusters_and_malformed_sequences() {
        let mut term = new_term(12, 2, 0);
        term.feed("界e\u{0301}\x1b[999;999m\x1b]7501;v=1;state=blocked\x07ok".as_bytes());
        let grid = term.snapshot();
        let wide = cell(&grid, 0, 0);
        assert_eq!(wide.text, "界");
        assert!(wide.wide);
        assert!(!wide.wide_spacer);
        let spacer = cell(&grid, 0, 1);
        assert_eq!(spacer.text, " ");
        assert!(spacer.wide_spacer);
        assert_eq!(cell(&grid, 0, 2).text, "e\u{0301}");
        assert_eq!(grid.row_text(0), "界e\u{0301}ok");
    }

    #[test]
    fn cursor_hides_under_dectcem() {
        let mut term = new_term(10, 2, 0);
        term.feed(b"hi\x1b[?25l");
        assert_eq!(term.snapshot().cursor, None);
        term.feed(b"\x1b[?25h");
        assert_eq!(
            term.snapshot().cursor,
            Some(CursorState {
                col: 2,
                row: 0,
                visible: true,
            })
        );
    }
}
