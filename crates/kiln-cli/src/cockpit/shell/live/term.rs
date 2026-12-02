//! RAII terminal mode guard guaranteeing raw mode and alternate screen cleanup.

/// Restores cursor visibility, alternate screen, and raw mode on normal exit,
/// early error, or panic unwind.
#[derive(Debug)]
pub(super) struct TerminalGuard {
    has_alt_screen: bool,
    is_restored: bool,
}

impl TerminalGuard {
    pub(super) fn enter(stdout: &mut std::io::Stdout) -> Result<Self, String> {
        crossterm::terminal::enable_raw_mode().map_err(|err| format!("enable raw mode: {err}"))?;
        let mut guard = Self {
            has_alt_screen: false,
            is_restored: false,
        };
        crossterm::execute!(
            stdout,
            crossterm::terminal::EnterAlternateScreen,
            crossterm::cursor::Hide
        )
        .map_err(|err| format!("enter alternate screen: {err}"))?;
        guard.has_alt_screen = true;
        Ok(guard)
    }

    pub(super) fn restore(&mut self) {
        if self.is_restored {
            return;
        }
        self.is_restored = true;
        let mut stdout = std::io::stdout();
        let screen_result = if self.has_alt_screen {
            crossterm::execute!(
                stdout,
                crossterm::cursor::Show,
                crossterm::terminal::LeaveAlternateScreen
            )
        } else {
            crossterm::execute!(stdout, crossterm::cursor::Show)
        };
        if let Err(err) = screen_result {
            eprintln!("kiln cockpit: restore terminal screen failed: {err}");
        }
        if let Err(err) = crossterm::terminal::disable_raw_mode() {
            eprintln!("kiln cockpit: disable raw mode failed: {err}");
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}
