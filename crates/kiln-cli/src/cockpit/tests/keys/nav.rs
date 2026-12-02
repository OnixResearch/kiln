//! CLI option decoding, tab switching, scrolling, and Cairn/help/quit navigation tests.

fn press(code: crossterm::event::KeyCode) -> crossterm::event::KeyEvent {
    crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE)
}

fn send_key(
    client: &ureq::Agent,
    state: &mut crate::cockpit::core::store::UiState,
    code: crossterm::event::KeyCode,
    context: &crate::runtime::ProcessContext,
) -> crate::cockpit::shell::input::LoopControl {
    crate::cockpit::shell::input::handle_key(client, state, press(code), context)
}

#[test]
fn cli_options_and_tab_cycling_work() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut state = super::super::fixture::rich_ui_state();

    let parsed = crate::cockpit::core::args::decode_launch(
        [
            "--server".to_owned(),
            "http://127.0.0.1:8095/".to_owned(),
            "--view".to_owned(),
            "cairn".to_owned(),
        ]
        .into_iter(),
    );
    assert_eq!(
        parsed,
        Ok(crate::cockpit::core::args::LaunchOutcome::Options(
            crate::cockpit::core::args::LaunchOptions {
                url: Some("http://127.0.0.1:8095".to_owned()),
                view: crate::cockpit::core::args::Tab::Cairn,
                filter: String::new(),
                is_once: false,
                is_osc_enabled: true,
            }
        ))
    );

    assert!(matches!(
        send_key(
            &client,
            &mut state,
            crossterm::event::KeyCode::Tab,
            &context
        ),
        crate::cockpit::shell::input::LoopControl::Continue
    ));
    assert_eq!(state.view, crate::cockpit::core::args::Tab::Claims);
    assert!(matches!(
        send_key(
            &client,
            &mut state,
            crossterm::event::KeyCode::BackTab,
            &context
        ),
        crate::cockpit::shell::input::LoopControl::Continue
    ));
    assert_eq!(state.view, crate::cockpit::core::args::Tab::Machines);
}

#[test]
fn work_tab_scrolling_preserves_per_tab_selection() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut state = super::super::fixture::rich_ui_state();

    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('3'),
        &context,
    );
    assert_eq!(state.view, crate::cockpit::core::args::Tab::Work);
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::PageDown,
        &context,
    );
    assert_eq!(state.selected(), 10);
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('G'),
        &context,
    );
    assert_eq!(state.selected(), 34);
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('g'),
        &context,
    );
    assert_eq!(state.selected(), 0);
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::PageDown,
        &context,
    );
    assert_eq!(state.selected(), 10);
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('1'),
        &context,
    );
    assert_eq!(state.selected(), 0);
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('3'),
        &context,
    );
    assert_eq!(state.selected(), 10);
}

#[test]
fn cairn_controls_and_direct_tab_shortcuts_work() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut state = super::super::fixture::rich_ui_state();

    for ch in ['5', 'v', 'a', 't', 'D'] {
        let _ctrl = send_key(
            &client,
            &mut state,
            crossterm::event::KeyCode::Char(ch),
            &context,
        );
    }
    assert_eq!(state.view, crate::cockpit::core::args::Tab::Cairn);
    assert_eq!(
        state.cairn_submode,
        crate::cockpit::core::model::CairnSubMode::Changes
    );
    assert_eq!(state.cairn_agent_kind(), "claude");
    assert_eq!(state.cairn_partition().as_deref(), Some("batch"));
    assert!(matches!(
        state.pending,
        Some(crate::cockpit::core::model::PendingConfirm::SlurmCairnDagPlan(ref witness))
            if witness.as_inner().root_change_id.is_some()
    ));

    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('n'),
        &context,
    );
    assert!(state.pending.is_none());
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('6'),
        &context,
    );
    assert_eq!(state.view, crate::cockpit::core::args::Tab::Slurm);
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('7'),
        &context,
    );
    assert_eq!(state.view, crate::cockpit::core::args::Tab::Merge);
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('8'),
        &context,
    );
    assert_eq!(state.view, crate::cockpit::core::args::Tab::Egglog);
}

#[test]
fn help_toggle_filter_escape_and_clean_quit_work() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut state = super::super::fixture::rich_ui_state();

    assert!(!state.is_help_visible);
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('?'),
        &context,
    );
    assert!(state.is_help_visible);
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('?'),
        &context,
    );
    assert!(!state.is_help_visible);

    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('/'),
        &context,
    );
    assert!(state.is_editing_filter);
    assert!(matches!(
        send_key(
            &client,
            &mut state,
            crossterm::event::KeyCode::Char('q'),
            &context
        ),
        crate::cockpit::shell::input::LoopControl::Continue
    ));
    assert_eq!(state.filter, "q");
    let _ctrl = send_key(
        &client,
        &mut state,
        crossterm::event::KeyCode::Esc,
        &context,
    );
    assert!(!state.is_editing_filter);
    assert!(state.filter.is_empty());
    assert!(matches!(
        send_key(
            &client,
            &mut state,
            crossterm::event::KeyCode::Char('q'),
            &context
        ),
        crate::cockpit::shell::input::LoopControl::Quit
    ));
}
