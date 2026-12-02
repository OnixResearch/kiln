//! Interactive keyboard event routing and operator action staging.

mod cairn;
mod confirm;
mod filter;
mod fleet;
mod nav;
mod ops;

/// Control transition returned after handling one terminal key event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LoopControl {
    Continue,
    RefreshNow,
    CapturePane { machine: String, pane_id: String },
    Quit,
}

/// Dispatch one keyboard event against the current UI state and process context.
pub(crate) fn handle_key(
    client: &ureq::Agent,
    state: &mut crate::cockpit::core::store::UiState,
    key: crossterm::event::KeyEvent,
    context: &crate::runtime::ProcessContext,
) -> LoopControl {
    if key
        .modifiers
        .contains(crossterm::event::KeyModifiers::CONTROL)
        && key.code == crossterm::event::KeyCode::Char('c')
    {
        return LoopControl::Quit;
    }
    if state.is_editing_filter {
        return filter::handle_edit(state, key);
    }
    if let Some(pending) = state.pending.clone() {
        return confirm::handle_pending(client, state, pending, key, context);
    }
    if key
        .modifiers
        .contains(crossterm::event::KeyModifiers::CONTROL)
    {
        return nav::handle_ctrl(state, key.code);
    }
    if key.modifiers.contains(crossterm::event::KeyModifiers::ALT) {
        return LoopControl::Continue;
    }
    if let Some(control) = nav::handle_motion(state, key.code) {
        return control;
    }
    if let Some(control) = fleet::handle_action(state, key.code, context) {
        return control;
    }
    if let Some(control) = ops::handle_action(state, key.code, context) {
        return control;
    }
    LoopControl::Continue
}
