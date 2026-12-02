//! Tests for OSC 7501/7577 protocol helpers, Egglog checks, plain output, and HTTP errors.

#[test]
fn osc7501_reports_overload_alert_and_clears_on_recovery() {
    let mut overloaded = crate::cockpit::core::model::empty_snapshot("running".to_owned(), None);
    let mut host = super::fixture::machine("aspen3", "available");
    host.cpu_pct = Some(100);
    host.mem_pct = Some(82);
    host.overloaded = true;
    overloaded.machines = vec![host];
    overloaded.observed_at_ms = 1_000;

    let empty = std::collections::BTreeSet::new();
    let (reports, alerts) =
        crate::cockpit::render::osc::compute_status_reports(&overloaded, &empty);
    assert!(alerts.contains("machine/aspen3"));
    assert_eq!(reports.len(), 2);
    assert_eq!(
        reports.first().map(|report| report.state),
        Some(kiln_ui_core::terminal_protocol::ProgramState::Blocked)
    );
    assert_eq!(
        reports.get(1).and_then(|report| report.id.as_deref()),
        Some("machine/aspen3")
    );

    let mut recovered = crate::cockpit::core::model::empty_snapshot("running".to_owned(), None);
    let mut healthy = super::fixture::machine("aspen3", "available");
    healthy.cpu_pct = Some(25);
    healthy.mem_pct = Some(40);
    recovered.machines = vec![healthy];
    recovered.observed_at_ms = 2_000;

    let (reports2, alerts2) =
        crate::cockpit::render::osc::compute_status_reports(&recovered, &alerts);
    assert!(alerts2.is_empty());
    assert_eq!(
        reports2.first().map(|report| report.state),
        Some(kiln_ui_core::terminal_protocol::ProgramState::Idle)
    );
    assert_eq!(
        reports2.get(1),
        Some(&kiln_ui_core::terminal_protocol::ProgramStatusReport::clear(Some("machine/aspen3")))
    );
}

#[test]
fn resume_argv_preserves_filter_and_encodes_valid_osc7577_sequence() {
    let argv = crate::cockpit::core::args::resume_argv_for_section(
        "kiln",
        "https://kiln.blr.dev",
        kiln_ui_core::fleet_snapshot::CockpitSection::Work,
        "aspen",
    );
    assert_eq!(
        argv,
        vec![
            "kiln",
            "cockpit",
            "--url",
            "https://kiln.blr.dev",
            "--view",
            "work",
            "--filter",
            "aspen"
        ]
    );
    let report = kiln_ui_core::terminal_protocol::ProgramResumeReport {
        pid: 4242,
        time: 1_795_543_200,
        action: kiln_ui_core::terminal_protocol::ProgramResumeAction::Resume {
            argv,
            cwd: Some("/home/brittonr".to_owned()),
        },
    };
    let encoded = report.encode("dummy-token-replace-me");
    assert!(encoded.is_ok());
    assert!(
        encoded
            .unwrap_or_default()
            .starts_with("\x1b]7577;pid=4242:")
    );
}

#[test]
fn bar_gauge_and_pane_osc7501_summarizer_work() {
    assert_eq!(crate::cockpit::core::text::bar_gauge(0), "[----------]");
    assert_eq!(crate::cockpit::core::text::bar_gauge(60), "[######----]");
    assert_eq!(crate::cockpit::core::text::bar_gauge(100), "[##########]");

    let pane_out = "running tests...\n\x1b]7501;state=blocked:kind=permission:app=omp:msg=QXBwcm92ZSBkZXBsb3k/\x1b\\";
    assert_eq!(
        crate::cockpit::render::osc::summarize_pane_status(pane_out),
        Some("OSC 7501: omp:blocked (Approve deploy?)".to_owned())
    );
}

#[test]
fn local_egglog_self_check_verifies_both_modes() {
    let out = crate::cockpit::core::egglog::local_self_check();
    assert!(out.contains("Verified"));
}

#[test]
fn plain_snapshot_renders_rv_drift_pause_taints_and_finalizers() {
    let mut host = super::fixture::machine("aspen3", "available");
    host.cpu_pct = Some(20);
    host.mem_pct = Some(30);
    host.drift_state = Some("drifted".to_owned());
    host.pause_reason = Some("kernel upgrade".to_owned());
    host.taint_count = 2;

    let mut snap = crate::cockpit::core::model::empty_snapshot("running".to_owned(), None);
    snap.machines = vec![host];
    snap.finalizers = vec![kiln_ui_core::fleet_snapshot::FinalizerSnapshot {
        attempt: "att-1".to_owned(),
        phase: "stuck".to_owned(),
        pending_count: 1,
        stuck_key: Some("worktree_pruned".to_owned()),
        last_error: Some("ssh timeout".to_owned()),
    }];
    snap.head_rv = 42;

    let rendered = crate::cockpit::render::plain::format_snapshot("https://kiln.blr.dev", &snap);
    assert!(rendered.contains("rv: 42"), "{rendered}");
    assert!(rendered.contains("finalizers: 1"), "{rendered}");
    assert!(
        rendered.contains("[DRIFTED] [PAUSED] [taints=2]"),
        "{rendered}"
    );
    assert!(
        rendered.contains("att-1 [stuck] pending=1 stuck=worktree_pruned"),
        "{rendered}"
    );
}

#[test]
fn plain_once_snapshot_sanitizes_ansi_and_covers_all_sections() {
    let mut state = super::fixture::rich_ui_state();
    if let Some(first) = state.snapshot.machines.first_mut() {
        first.name = "aspen-\x1b[31mred\x1b[0m".to_owned();
    }
    if let Some(first) = state.snapshot.claims.first_mut() {
        first.purpose = "fix \x1b]7501;spoof\x07 bug".to_owned();
    }
    if let Some(first) = state.snapshot.work.first_mut() {
        first.title = "build \x1b[32mgreen\x1b[0m".to_owned();
    }
    let out = crate::cockpit::render::plain::format_snapshot_full(
        "http://127.0.0.1:8095",
        &state.snapshot,
        &state.machine_drift,
        &state.extras,
    );
    assert!(
        !out.contains('\x1b'),
        "raw ESC leaked in --once output:\n{out}"
    );
    for section in [
        "MACHINES:",
        "FINALIZERS:",
        "CLAIMS:",
        "WORK QUEUE:",
        "PANES:",
        "FAIR-SHARE:",
        "SLURM (",
        "CAIRN (",
        "MERGE QUEUE (",
        "EGGLOG:",
    ] {
        assert!(
            out.contains(section),
            "--once output missing {section}:\n{out}"
        );
    }
    assert!(out.contains("... (+29 more work items)"), "{out}");
    assert!(out.contains("... (+2 more panes)"), "{out}");
    assert!(out.contains("... (+6 more projects)"), "{out}");
}

#[test]
fn server_error_extractor_surfaces_json_error_concisely() {
    assert_eq!(
        crate::cockpit::sync::http::extract_server_error(
            r#"{"error":"capture expects an empty JSON object","code":"fleet_body"}"#
        ),
        Some("capture expects an empty JSON object".to_owned())
    );
    assert_eq!(
        crate::cockpit::sync::http::extract_server_error(
            r#"{"message":"database \u001b[31mlocked\u001b[0m"}"#
        ),
        Some("database locked".to_owned())
    );
    assert_eq!(
        crate::cockpit::sync::http::short_url_path(
            "http://127.0.0.1:8095/v1/machines/aspen3/windows/t2j/capture?lines=20"
        ),
        "/v1/machines/aspen3/windows/t2j/capture?lines=20"
    );

    let client = ureq::AgentBuilder::new().build();
    let context = super::fixture::process_context();
    let mut state = super::fixture::rich_ui_state();
    state.view = crate::cockpit::core::args::Tab::Panes;
    let ctrl = crate::cockpit::shell::input::handle_key(
        &client,
        &mut state,
        crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        ),
        &context,
    );
    assert!(matches!(
        ctrl,
        crate::cockpit::shell::input::LoopControl::CapturePane { ref machine, ref pane_id }
            if machine == "aspen-0" && pane_id == "pane-00"
    ));
}

#[test]
fn plain_once_work_queue_reports_status_breakdown_and_sanitizes_deferral_reason() {
    let mut deferred = super::fixture::work_item(50, "onixresearch/noble-lang", "cairn:demo");
    deferred.deferral_reason = Some("no free slot \x1b[31mon host\x1b[0m".to_owned());
    let ready = super::fixture::work_item(1, "onixresearch/kiln", "cairn:ready-item");
    let mut blocked = super::fixture::work_item(5, "onixresearch/kiln", "cairn:blocked-item");
    blocked.blocked = true;
    let mut exhausted = super::fixture::work_item(10, "onixresearch/kiln", "cairn:exhausted-item");
    exhausted.exhausted = true;

    let mut snap = crate::cockpit::core::model::empty_snapshot(String::new(), None);
    snap.work = vec![deferred, ready, blocked, exhausted];
    let rendered = crate::cockpit::render::plain::format_snapshot("http://127.0.0.1:8095", &snap);
    assert!(
        rendered.contains("WORK QUEUE: (ready: 1, deferred: 1, blocked: 1, exhausted: 1)"),
        "{rendered}"
    );
    assert!(
        rendered
            .contains("[p50 DEFERRED] onixresearch/noble-lang — cairn:demo (no free slot on host)"),
        "{rendered}"
    );
    assert!(!rendered.contains('\x1b'), "raw ESC leaked:\n{rendered}");

    let mut linear_item =
        super::fixture::work_item(100, "onixresearch/kiln", "ENG-123: Swappable Linear intake");
    linear_item.source_kind = "linear_issue".to_owned();
    let mut linear_snap = crate::cockpit::core::model::empty_snapshot(String::new(), None);
    linear_snap.work = vec![linear_item];
    let linear_out =
        crate::cockpit::render::plain::format_snapshot("http://127.0.0.1:8095", &linear_snap);
    assert!(
        linear_out.contains(
            "[p100 READY] onixresearch/kiln — ENG-123: Swappable Linear intake [linear_issue]"
        ),
        "{linear_out}"
    );
}
