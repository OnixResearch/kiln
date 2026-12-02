//! Tab switching, cursor movement, help toggle, and pane capture triggers.

pub(super) fn handle_ctrl(
    state: &mut crate::cockpit::core::store::UiState,
    code: crossterm::event::KeyCode,
) -> super::LoopControl {
    let crossterm::event::KeyCode::Char(ch) = code else {
        return super::LoopControl::Continue;
    };
    match ch {
        'd' | 'D' => state.move_cursor(crate::cockpit::core::text::PAGE_SCROLL_STEP),
        'u' | 'U' => state.move_cursor(-crate::cockpit::core::text::PAGE_SCROLL_STEP),
        _ => {}
    }
    super::LoopControl::Continue
}

pub(super) fn handle_motion(
    state: &mut crate::cockpit::core::store::UiState,
    code: crossterm::event::KeyCode,
) -> Option<super::LoopControl> {
    if let crossterm::event::KeyCode::Char(ch) = code {
        return handle_char(state, ch);
    }
    handle_special_key(state, code)
}

fn handle_char(
    state: &mut crate::cockpit::core::store::UiState,
    ch: char,
) -> Option<super::LoopControl> {
    match ch {
        'q' => Some(super::LoopControl::Quit),
        '1' => Some(switch_view(
            state,
            crate::cockpit::core::args::Tab::Machines,
        )),
        '2' => Some(switch_view(state, crate::cockpit::core::args::Tab::Claims)),
        '3' => Some(switch_view(state, crate::cockpit::core::args::Tab::Work)),
        '4' => Some(switch_view(state, crate::cockpit::core::args::Tab::Panes)),
        '5' => Some(switch_view(state, crate::cockpit::core::args::Tab::Cairn)),
        '6' => Some(switch_view(state, crate::cockpit::core::args::Tab::Slurm)),
        '7' => Some(switch_view(state, crate::cockpit::core::args::Tab::Merge)),
        '8' => Some(switch_view(state, crate::cockpit::core::args::Tab::Egglog)),
        '/' => {
            state.is_editing_filter = true;
            state.notice = Some("Type filter text (Enter to apply, Esc to clear)".to_owned());
            Some(super::LoopControl::Continue)
        }
        'j' => {
            state.move_cursor(1);
            Some(super::LoopControl::Continue)
        }
        'k' => {
            state.move_cursor(-1);
            Some(super::LoopControl::Continue)
        }
        'g' => {
            state.jump_top();
            Some(super::LoopControl::Continue)
        }
        'G' => {
            state.jump_bottom();
            Some(super::LoopControl::Continue)
        }
        'r' => {
            state.notice = Some("Refreshing...".to_owned());
            Some(super::LoopControl::RefreshNow)
        }
        '?' => {
            state.is_help_visible = !state.is_help_visible;
            Some(super::LoopControl::Continue)
        }
        _ => None,
    }
}

fn handle_special_key(
    state: &mut crate::cockpit::core::store::UiState,
    code: crossterm::event::KeyCode,
) -> Option<super::LoopControl> {
    if code == crossterm::event::KeyCode::Tab {
        return Some(switch_view(state, state.view.next()));
    }
    if code == crossterm::event::KeyCode::BackTab {
        return Some(switch_view(state, state.view.prev()));
    }
    if code == crossterm::event::KeyCode::Esc {
        return handle_escape(state);
    }
    if code == crossterm::event::KeyCode::Down {
        state.move_cursor(1);
        return Some(super::LoopControl::Continue);
    }
    if code == crossterm::event::KeyCode::Up {
        state.move_cursor(-1);
        return Some(super::LoopControl::Continue);
    }
    if code == crossterm::event::KeyCode::PageDown {
        state.move_cursor(crate::cockpit::core::text::PAGE_SCROLL_STEP);
        return Some(super::LoopControl::Continue);
    }
    if code == crossterm::event::KeyCode::PageUp {
        state.move_cursor(-crate::cockpit::core::text::PAGE_SCROLL_STEP);
        return Some(super::LoopControl::Continue);
    }
    if code == crossterm::event::KeyCode::Home {
        state.jump_top();
        return Some(super::LoopControl::Continue);
    }
    if code == crossterm::event::KeyCode::End {
        state.jump_bottom();
        return Some(super::LoopControl::Continue);
    }
    if code == crossterm::event::KeyCode::Enter {
        return handle_pane_capture(state);
    }
    None
}

fn switch_view(
    state: &mut crate::cockpit::core::store::UiState,
    next: crate::cockpit::core::args::Tab,
) -> super::LoopControl {
    state.view = next;
    state.clamp_selection();
    super::LoopControl::Continue
}

fn handle_escape(state: &mut crate::cockpit::core::store::UiState) -> Option<super::LoopControl> {
    if !state.filter.is_empty() {
        state.filter.clear();
        state.clamp_selection();
        state.notice = Some("Filter cleared.".to_owned());
        return Some(super::LoopControl::Continue);
    }
    if state.is_help_visible {
        state.is_help_visible = false;
        return Some(super::LoopControl::Continue);
    }
    if state.view == crate::cockpit::core::args::Tab::Panes && state.pane_preview.is_some() {
        state.pane_preview = None;
        state.pane_osc_summary = None;
        state.notice = Some("Closed pane preview.".to_owned());
        return Some(super::LoopControl::Continue);
    }
    None
}

fn handle_pane_capture(
    state: &mut crate::cockpit::core::store::UiState,
) -> Option<super::LoopControl> {
    if state.view != crate::cockpit::core::args::Tab::Panes {
        return None;
    }
    let target = state
        .filtered_panes()
        .get(state.selected())
        .map(|pane| (pane.machine.clone(), pane.pane_id.clone()));
    if let Some((machine, pane_id)) = target {
        state.notice = Some(format!("Capturing pane {machine}:{pane_id}..."));
        return Some(super::LoopControl::CapturePane { machine, pane_id });
    }
    Some(super::LoopControl::Continue)
}
