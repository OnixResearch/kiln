//! Live query editing keybindings (`/` mode).

pub(super) fn handle_edit(
    state: &mut crate::cockpit::core::store::UiState,
    key: crossterm::event::KeyEvent,
) -> super::LoopControl {
    if key
        .modifiers
        .contains(crossterm::event::KeyModifiers::CONTROL)
    {
        handle_ctrl_edit(state, key.code);
        return super::LoopControl::Continue;
    }
    if key.modifiers.contains(crossterm::event::KeyModifiers::ALT) {
        return super::LoopControl::Continue;
    }
    apply_edit_key(state, key.code);
    super::LoopControl::Continue
}

fn handle_ctrl_edit(
    state: &mut crate::cockpit::core::store::UiState,
    code: crossterm::event::KeyCode,
) {
    let crossterm::event::KeyCode::Char(ch) = code else {
        return;
    };
    match ch {
        'u' | 'U' => {
            state.filter.clear();
            state.clamp_selection();
        }
        'w' | 'W' => {
            state.filter = trim_trailing_word(&state.filter);
            state.clamp_selection();
        }
        _ => {}
    }
}

fn apply_edit_key(
    state: &mut crate::cockpit::core::store::UiState,
    code: crossterm::event::KeyCode,
) {
    if code == crossterm::event::KeyCode::Enter {
        state.is_editing_filter = false;
        state.clamp_selection();
        state.notice = if state.filter.is_empty() {
            Some("Filter cleared.".to_owned())
        } else {
            Some(format!("Filter active: '{}'", state.filter))
        };
        return;
    }
    if code == crossterm::event::KeyCode::Esc {
        state.is_editing_filter = false;
        state.filter.clear();
        state.clamp_selection();
        state.notice = Some("Filter cleared.".to_owned());
        return;
    }
    if code == crossterm::event::KeyCode::Backspace {
        let _removed = state.filter.pop();
        state.clamp_selection();
        return;
    }
    if let crossterm::event::KeyCode::Char(ch) = code
        && !ch.is_control()
        && state.filter.chars().count() < crate::cockpit::core::text::MAX_FILTER_CHARS
    {
        state.filter.push(ch);
        state.clamp_selection();
    }
}

fn trim_trailing_word(text: &str) -> String {
    text.trim_end()
        .trim_end_matches(|ch: char| !ch.is_whitespace())
        .to_owned()
}
