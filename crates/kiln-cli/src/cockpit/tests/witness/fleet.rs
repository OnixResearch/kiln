//! Merge train, machine disruption budget, claim, and dispatch witness tests (T6-T9).

fn press_char(ch: char) -> crossterm::event::KeyEvent {
    crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char(ch),
        crossterm::event::KeyModifiers::NONE,
    )
}

#[test]
fn merge_train_invalid_states_block_flush_t6() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut mt_state = super::super::fixture::rich_ui_state();
    mt_state.view = crate::cockpit::core::args::Tab::Merge;
    let queued_entry = crate::cockpit::core::model::MergeQueueEntryRow {
        state: "QUEUED".to_owned(),
        position: Some(1),
        pr_number: 42,
        author: "alice".to_owned(),
        fifo_skips: 0,
        paths_summary: "src/lib.rs".to_owned(),
    };

    let mut paused_mq = super::super::fixture::empty_merge_queue("onixresearch/kiln", "abc123");
    paused_mq.is_paused = true;
    paused_mq.entries = vec![queued_entry.clone()];

    let mut active_mq = super::super::fixture::empty_merge_queue("onixresearch/kiln", "abc123");
    active_mq.active_batch_summary = Some("batch-1".to_owned());
    active_mq.entries = vec![queued_entry.clone()];

    let mut no_sha_mq = super::super::fixture::empty_merge_queue("onixresearch/kiln", "none");
    no_sha_mq.entries = vec![queued_entry];

    let empty_mq = super::super::fixture::empty_merge_queue("onixresearch/kiln", "abc123");

    for bad_mq in [paused_mq, active_mq, no_sha_mq, empty_mq] {
        mt_state.extras.merge_queue = Some(bad_mq);
        mt_state.pending = None;
        let _ctrl = crate::cockpit::shell::input::handle_key(
            &client,
            &mut mt_state,
            press_char('F'),
            &context,
        );
        assert!(
            mt_state.pending.is_none(),
            "invalid merge train must refuse 'F'"
        );
    }
}

#[test]
fn degraded_budget_saturated_and_invalid_hosts_block_t7() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut m_state = super::super::fixture::rich_ui_state();
    m_state.view = crate::cockpit::core::args::Tab::Machines;

    let mut deg = super::super::fixture::machine("deg-host", "available");
    deg.drift_state = Some("degraded".to_owned());
    deg.pause_reason = Some("drift".to_owned());

    let mut budget = super::super::fixture::machine("budget-host", "available");
    budget.drift_state = Some("in_sync".to_owned());

    let invalid = super::super::fixture::machine("INVALID_HOST", "available");

    m_state.snapshot.machines = vec![deg, budget, invalid];
    m_state.extras.disruption_budgets = vec![kiln_core::fleet::scheduling::FleetDisruptionBudget {
        name: "core".to_owned(),
        hosts: vec!["deg-host".to_owned(), "budget-host".to_owned()],
        max_unavailable: 1,
    }];
    m_state.set_selected(0);
    let _ctrl =
        crate::cockpit::shell::input::handle_key(&client, &mut m_state, press_char('P'), &context);
    assert!(
        m_state.pending.is_none(),
        "degraded host must refuse resume 'P'"
    );
    m_state.set_selected(1);
    let _ctrl =
        crate::cockpit::shell::input::handle_key(&client, &mut m_state, press_char('P'), &context);
    assert!(
        m_state.pending.is_none(),
        "budget-saturated host must refuse pause 'P'"
    );
    m_state.set_selected(2);
    let _ctrl =
        crate::cockpit::shell::input::handle_key(&client, &mut m_state, press_char('d'), &context);
    assert!(
        m_state.pending.is_none(),
        "invalid label must refuse drain 'd'"
    );
}

fn claim_row(
    identity: &str,
    fence: u64,
    expires_ms: u64,
    state: &str,
) -> kiln_ui_core::fleet_snapshot::ClaimSnapshot {
    kiln_ui_core::fleet_snapshot::ClaimSnapshot {
        identity: identity.to_owned(),
        scope: "repo".to_owned(),
        holder: "a@h".to_owned(),
        fence,
        purpose: "p".to_owned(),
        expires_ms: Some(expires_ms),
        state: Some(state.to_owned()),
    }
}

#[test]
fn invalid_claims_block_renew_and_release_t8() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let valid_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    let mut c_state = super::super::fixture::rich_ui_state();
    c_state.view = crate::cockpit::core::args::Tab::Claims;
    c_state.snapshot.observed_at_ms = 5_000;
    c_state.snapshot.claims = vec![
        claim_row(valid_hex, 0, 9_000, "open"),
        claim_row("not-hex", 1, 9_000, "open"),
        claim_row(valid_hex, 2, 9_000, "released"),
        claim_row(valid_hex, 3, 4_000, "open"),
    ];
    for idx in 0..4 {
        c_state.set_selected(idx);
        c_state.pending = None;
        let _ctrl = crate::cockpit::shell::input::handle_key(
            &client,
            &mut c_state,
            press_char('R'),
            &context,
        );
        assert!(c_state.pending.is_none(), "claim[{idx}] must refuse 'R'");
    }
    for idx in 0..3 {
        c_state.set_selected(idx);
        c_state.pending = None;
        let _ctrl = crate::cockpit::shell::input::handle_key(
            &client,
            &mut c_state,
            press_char('x'),
            &context,
        );
        assert!(c_state.pending.is_none(), "claim[{idx}] must refuse 'x'");
    }
}

#[test]
fn connecting_dispatch_and_empty_sync_block_t9() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut d_state = super::super::fixture::rich_ui_state();
    d_state.snapshot.dispatch_state = "connecting".to_owned();
    let _ctrl =
        crate::cockpit::shell::input::handle_key(&client, &mut d_state, press_char('p'), &context);
    assert!(
        d_state.pending.is_none(),
        "'p' on connecting dispatch must refuse"
    );
    d_state.view = crate::cockpit::core::args::Tab::Cairn;
    d_state.extras.cairn_projects.clear();
    let _ctrl =
        crate::cockpit::shell::input::handle_key(&client, &mut d_state, press_char('S'), &context);
    assert!(d_state.pending.is_none(), "'S' with 0 projects must refuse");
}
