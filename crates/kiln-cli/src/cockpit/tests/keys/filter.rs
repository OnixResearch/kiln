//! Filter isolation, control-chord handling, claim scope enrichment, and dry-run DAG notices.

fn send_event(
    client: &ureq::Agent,
    state: &mut crate::cockpit::core::store::UiState,
    code: crossterm::event::KeyCode,
    modifiers: crossterm::event::KeyModifiers,
    context: &crate::runtime::ProcessContext,
) -> crate::cockpit::shell::input::LoopControl {
    let event = crossterm::event::KeyEvent::new(code, modifiers);
    crate::cockpit::shell::input::handle_key(client, state, event, context)
}

#[test]
fn enrich_claim_scopes_and_dry_run_dag_notice_handle_live_shapes() {
    let raw_claims = r#"{
        "claims": [
            {
                "identity": "id-1",
                "scope": { "target": { "repository": "onixresearch/kiln" }, "path": { "path": "crates/kiln-cli" } },
                "fence": 1971
            }
        ]
    }"#;
    let mut rows = vec![kiln_ui_core::fleet_snapshot::ClaimSnapshot {
        identity: "id-1".to_owned(),
        scope: "onixresearch/kiln".to_owned(),
        holder: "antigravity@britton-desktop".to_owned(),
        fence: 1971,
        purpose: "audit".to_owned(),
        expires_ms: None,
        state: None,
    }];
    crate::cockpit::parse::claims::enrich_scopes(&mut rows, raw_claims);
    assert_eq!(
        rows.first().map(|row| row.scope.as_str()),
        Some("onixresearch/kiln crates/kiln-cli")
    );

    let dry_resp = serde_json::json!({
        "wave_id": "wave-7",
        "repository": "onixresearch/kiln",
        "agent_kind": "omp",
        "partition": "batch",
        "dry_run": true,
        "submitted_count": 0,
        "skipped_count": 1,
        "nodes": [
            { "change_id": "c1", "stage": "ready" },
            { "change_id": "c2", "stage": "ready" },
            { "change_id": "c3", "stage": "archived", "skipped_reason": "archived" }
        ]
    });
    let msg = crate::cockpit::parse::slurm::format_dag_response(&dry_resp);
    assert!(msg.contains("2 planned, 1 skipped"), "{msg}");
    assert!(msg.contains("part=batch"), "{msg}");
}

#[test]
fn editing_mode_isolates_hotkeys() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut state = super::super::fixture::rich_ui_state();
    state.view = crate::cockpit::core::args::Tab::Machines;

    let _ctrl = send_event(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('/'),
        crossterm::event::KeyModifiers::NONE,
        &context,
    );
    assert!(state.is_editing_filter);
    for ch in [
        'q', 'p', 'P', 'd', 'r', 'L', 'S', 'D', 'R', 'x', 'm', 'F', 'e', 'E', 'v', 'a', 't', '?',
        '1', '2', '3', '4', '5', '6', '7', '8',
    ] {
        let ctrl = send_event(
            &client,
            &mut state,
            crossterm::event::KeyCode::Char(ch),
            crossterm::event::KeyModifiers::NONE,
            &context,
        );
        assert!(
            matches!(ctrl, crate::cockpit::shell::input::LoopControl::Continue),
            "hotkey '{ch}' escaped filter mode"
        );
        assert_eq!(state.view, crate::cockpit::core::args::Tab::Machines);
        assert!(state.pending.is_none());
        assert!(!state.is_help_visible);
    }
    assert!(state.filter.contains("qpPdrLS"));
}

#[test]
fn editing_mode_control_chords_clear_and_delete_words() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut state = super::super::fixture::rich_ui_state();
    state.is_editing_filter = true;
    state.filter = "abc".to_owned();

    let _ctrl = send_event(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('u'),
        crossterm::event::KeyModifiers::CONTROL,
        &context,
    );
    assert!(state.filter.is_empty());
    let _ctrl = send_event(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('q'),
        crossterm::event::KeyModifiers::ALT,
        &context,
    );
    assert!(state.filter.is_empty());

    for ch in "hello world".chars() {
        let _ctrl = send_event(
            &client,
            &mut state,
            crossterm::event::KeyCode::Char(ch),
            crossterm::event::KeyModifiers::NONE,
            &context,
        );
    }
    let _ctrl = send_event(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('w'),
        crossterm::event::KeyModifiers::CONTROL,
        &context,
    );
    assert_eq!(state.filter, "hello ");
}

#[test]
fn normal_mode_ignores_ctrl_and_alt_hotkeys() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut state = super::super::fixture::rich_ui_state();
    state.is_editing_filter = true;

    let _ctrl = send_event(
        &client,
        &mut state,
        crossterm::event::KeyCode::Enter,
        crossterm::event::KeyModifiers::NONE,
        &context,
    );
    assert!(!state.is_editing_filter);
    let ctrl_p = send_event(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('p'),
        crossterm::event::KeyModifiers::CONTROL,
        &context,
    );
    assert!(matches!(
        ctrl_p,
        crate::cockpit::shell::input::LoopControl::Continue
    ));
    assert!(state.pending.is_none());
    let alt_q = send_event(
        &client,
        &mut state,
        crossterm::event::KeyCode::Char('q'),
        crossterm::event::KeyModifiers::ALT,
        &context,
    );
    assert!(matches!(
        alt_q,
        crate::cockpit::shell::input::LoopControl::Continue
    ));
}
