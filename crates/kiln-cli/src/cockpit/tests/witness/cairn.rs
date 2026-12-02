//! Cairn & Slurm witness guard tests (completed changes, T1-T5).

fn press_char(ch: char) -> crossterm::event::KeyEvent {
    crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char(ch),
        crossterm::event::KeyModifiers::NONE,
    )
}

#[test]
fn live_launch_refuses_completed_changes_before_confirm() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut state = super::super::fixture::rich_ui_state();
    state.view = crate::cockpit::core::args::Tab::Cairn;
    state.cairn_submode = crate::cockpit::core::model::CairnSubMode::Changes;
    state
        .extras
        .cairn_projects
        .push(crate::cockpit::core::model::CairnProjectRow {
            name: "onix-core".to_owned(),
            repository: "onixcomputer/onix-core".to_owned(),
            checkout: Some("/srv/onix-core".to_owned()),
            mode: "dispatchable".to_owned(),
            open_changes: 2,
            tasks_done: 61,
            tasks_total: 64,
        });
    state.extras.cairn_changes = vec![
        crate::cockpit::core::model::CairnChangeRow {
            repository: "onixcomputer/onix-core".to_owned(),
            change_id: "done-only".to_owned(),
            stage: "ready".to_owned(),
            task_done: 60,
            task_total: 60,
            depends_on: Vec::new(),
            summary: String::new(),
        },
        crate::cockpit::core::model::CairnChangeRow {
            repository: "onixcomputer/onix-core".to_owned(),
            change_id: "still-open".to_owned(),
            stage: "ready".to_owned(),
            task_done: 1,
            task_total: 4,
            depends_on: Vec::new(),
            summary: String::new(),
        },
    ];

    state.set_selected(0);
    let _ctrl =
        crate::cockpit::shell::input::handle_key(&client, &mut state, press_char('L'), &context);
    assert!(
        state.pending.is_none(),
        "completed Cairn change must never arm live Slurm launch confirm"
    );
    assert!(
        state
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("already complete")),
        "expected refusal notice, got {:?}",
        state.notice
    );

    state.notice = None;
    let _ctrl =
        crate::cockpit::shell::input::handle_key(&client, &mut state, press_char('D'), &context);
    assert!(matches!(
        state.pending,
        Some(crate::cockpit::core::model::PendingConfirm::SlurmCairnDagPlan(_))
    ));
    state.pending = None;

    state.set_selected(1);
    state.notice = None;
    let _ctrl =
        crate::cockpit::shell::input::handle_key(&client, &mut state, press_char('L'), &context);
    assert!(matches!(
        state.pending,
        Some(crate::cockpit::core::model::PendingConfirm::SlurmCairnDagLaunch(_))
    ));
}

#[test]
fn empty_changes_block_dag_t1_t2() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut state = super::super::fixture::rich_ui_state();
    state.view = crate::cockpit::core::args::Tab::Cairn;
    state.cairn_submode = crate::cockpit::core::model::CairnSubMode::Projects;
    state.extras.cairn_changes.clear();
    state.set_selected(0);
    for key in ['L', 'D'] {
        state.pending = None;
        state.notice = None;
        let _ctrl = crate::cockpit::shell::input::handle_key(
            &client,
            &mut state,
            press_char(key),
            &context,
        );
        assert!(
            state.pending.is_none(),
            "'{key}' with empty cairn_changes must refuse"
        );
        assert!(state.notice.is_some());
    }
}

#[test]
fn cyclic_and_missing_checkout_block_dry_run_t2_t5() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut state = super::super::fixture::rich_ui_state();
    state.view = crate::cockpit::core::args::Tab::Cairn;
    state.cairn_submode = crate::cockpit::core::model::CairnSubMode::Projects;
    state.extras.cairn_projects = vec![
        crate::cockpit::core::model::CairnProjectRow {
            name: "cyclic".to_owned(),
            repository: "onixresearch/cyclic".to_owned(),
            checkout: Some("/srv/cyclic".to_owned()),
            mode: "dispatchable".to_owned(),
            open_changes: 2,
            tasks_done: 0,
            tasks_total: 2,
        },
        crate::cockpit::core::model::CairnProjectRow {
            name: "no-checkout".to_owned(),
            repository: "onixresearch/no-checkout".to_owned(),
            checkout: None,
            mode: "dispatchable".to_owned(),
            open_changes: 1,
            tasks_done: 0,
            tasks_total: 1,
        },
    ];
    state.extras.cairn_changes = vec![
        crate::cockpit::core::model::CairnChangeRow {
            repository: "onixresearch/cyclic".to_owned(),
            change_id: "cyc-a".to_owned(),
            stage: "ready".to_owned(),
            task_done: 0,
            task_total: 1,
            depends_on: vec!["cyc-b".to_owned()],
            summary: String::new(),
        },
        crate::cockpit::core::model::CairnChangeRow {
            repository: "onixresearch/cyclic".to_owned(),
            change_id: "cyc-b".to_owned(),
            stage: "ready".to_owned(),
            task_done: 0,
            task_total: 1,
            depends_on: vec!["cyc-a".to_owned()],
            summary: String::new(),
        },
        crate::cockpit::core::model::CairnChangeRow {
            repository: "onixresearch/no-checkout".to_owned(),
            change_id: "open-1".to_owned(),
            stage: "ready".to_owned(),
            task_done: 0,
            task_total: 1,
            depends_on: Vec::new(),
            summary: String::new(),
        },
    ];
    state.set_selected(0);
    let _ctrl =
        crate::cockpit::shell::input::handle_key(&client, &mut state, press_char('D'), &context);
    assert!(state.pending.is_none(), "cyclic DAG must refuse 'D'");
    state.set_selected(1);
    let _ctrl =
        crate::cockpit::shell::input::handle_key(&client, &mut state, press_char('D'), &context);
    assert!(state.pending.is_none(), "checkout: None must refuse 'D'");
}

#[test]
fn slurm_readiness_and_partition_allowlist_t3_t4() {
    let client = ureq::AgentBuilder::new().build();
    let context = super::super::fixture::process_context();
    let mut live_state = super::super::fixture::rich_ui_state();
    live_state.view = crate::cockpit::core::args::Tab::Cairn;
    live_state.cairn_submode = crate::cockpit::core::model::CairnSubMode::Projects;
    live_state.set_selected(0);

    let mut disabled = super::super::fixture::empty_slurm();
    disabled.is_configured = true;
    disabled.default_partition = "batch".to_owned();
    disabled.allowed_partitions = vec!["batch".to_owned()];

    let mut saturated = super::super::fixture::empty_slurm();
    saturated.is_configured = true;
    saturated.is_enabled = true;
    saturated.default_partition = "batch".to_owned();
    saturated.allowed_partitions = vec!["batch".to_owned()];
    saturated.active_jobs = 4;
    saturated.max_in_flight = 4;

    for bad_slurm in [
        None,
        Some(super::super::fixture::empty_slurm()),
        Some(disabled),
        Some(saturated),
    ] {
        live_state.extras.slurm = bad_slurm;
        live_state.pending = None;
        let _ctrl = crate::cockpit::shell::input::handle_key(
            &client,
            &mut live_state,
            press_char('L'),
            &context,
        );
        assert!(
            live_state.pending.is_none(),
            "bad slurm state must refuse live 'L'"
        );
    }

    let parsed_slurm = crate::cockpit::parse::slurm::status(
        r#"{
            "configured": true,
            "enabled": true,
            "default_partition": "cpu",
            "allowed_partitions": ["cpu"],
            "partitions": [
                { "name": "cpu", "state": "UP" },
                { "name": "secret-gpu", "state": "UP" }
            ]
        }"#,
    );
    assert!(parsed_slurm.is_some());
    if let Some(status) = parsed_slurm {
        assert_eq!(status.allowed_partitions, vec!["cpu".to_owned()]);
    }
}
