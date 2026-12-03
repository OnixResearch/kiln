//! Dogfooding Cairn DAG launchability, root-readiness, and ancestor-visibility tests.

fn write_change_with_tasks(
    checkout: &std::path::Path,
    change_id: &str,
    done: u32,
    total: u32,
    deps: &[&str],
) -> Result<(), String> {
    let dir = checkout.join(".cairn").join("changes").join(change_id);
    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    std::fs::write(
        dir.join("proposal.md"),
        format!("# Proposal: {change_id}\n\nSummary for {change_id}.\n"),
    )
    .map_err(|err| err.to_string())?;
    std::fs::write(dir.join("design.md"), format!("# Design: {change_id}\n"))
        .map_err(|err| err.to_string())?;

    let mut tasks = String::new();
    for idx in 0..total {
        let mark = if idx < done { 'x' } else { ' ' };
        tasks.push_str(&format!("- [{mark}] Task {}\n", idx + 1));
    }
    std::fs::write(dir.join("tasks.md"), tasks).map_err(|err| err.to_string())?;

    if !deps.is_empty() {
        let deps_json = serde_json::json!({ "depends_on": deps }).to_string();
        std::fs::write(dir.join("dependencies.json"), deps_json).map_err(|err| err.to_string())?;
    }
    Ok(())
}

fn find_change<'a>(
    items: &'a [super::super::CairnChangeSummary],
    id: &str,
) -> Result<&'a super::super::CairnChangeSummary, String> {
    items
        .iter()
        .find(|row| row.change_id == id)
        .ok_or_else(|| format!("missing change `{id}` in listed summaries"))
}

#[test]
fn list_changes_reports_completed_root_unlaunchable_and_distinguishes_ancestor_blocked_waves()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("kiln");
    std::fs::create_dir_all(&checkout).map_err(|err| err.to_string())?;
    let project = super::test_project(&checkout);

    write_change_with_tasks(&checkout, "extend-ci-triggers", 2, 3, &[])?;
    write_change_with_tasks(
        &checkout,
        "fence-trusted-workflow-effects",
        4,
        4,
        &["extend-ci-triggers"],
    )?;
    write_change_with_tasks(
        &checkout,
        "qualify-forge-ci-projections",
        3,
        3,
        &["fence-trusted-workflow-effects"],
    )?;
    write_change_with_tasks(&checkout, "shadow-buildbot-parity", 1, 3, &[])?;
    write_change_with_tasks(
        &checkout,
        "cut-over-onix-core-ci",
        0,
        3,
        &["shadow-buildbot-parity"],
    )?;
    write_change_with_tasks(&checkout, "stream-exact-build-discovery", 0, 4, &[])?;

    let (changes, repos) = super::super::list_changes(&[project], Some("onixresearch/kiln"), false)
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(repos, vec!["onixresearch/kiln".to_owned()]);
    assert_eq!(changes.len(), 6);

    // Completed root with an incomplete direct ancestor must NEVER report launchable.
    let fence = find_change(&changes, "fence-trusted-workflow-effects")?;
    assert!(fence.tasks_complete);
    assert!(!fence.launchable);
    assert!(!fence.root_ready);
    assert_eq!(fence.incomplete_ancestors, 1);
    assert!(
        fence
            .launch_block_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("complete"))
    );

    // Completed root with an incomplete transitive ancestor must NEVER report launchable.
    let qualify = find_change(&changes, "qualify-forge-ci-projections")?;
    assert!(qualify.tasks_complete);
    assert!(!qualify.launchable);
    assert!(!qualify.root_ready);
    assert_eq!(qualify.incomplete_ancestors, 1);
    assert!(qualify.launch_block_reason.is_some());

    // Incomplete root depending on an incomplete ancestor is DAG-wave launchable,
    // but root_ready is false and incomplete_ancestors is 1.
    let cut_over = find_change(&changes, "cut-over-onix-core-ci")?;
    assert!(!cut_over.tasks_complete);
    assert!(cut_over.launchable);
    assert!(!cut_over.root_ready);
    assert_eq!(cut_over.incomplete_ancestors, 1);
    assert!(cut_over.launch_block_reason.is_none());

    // Incomplete root with no dependencies is immediately root_ready and launchable.
    let discovery = find_change(&changes, "stream-exact-build-discovery")?;
    assert!(!discovery.tasks_complete);
    assert!(discovery.launchable);
    assert!(discovery.root_ready);
    assert_eq!(discovery.incomplete_ancestors, 0);
    assert!(discovery.launch_block_reason.is_none());

    Ok(())
}

#[test]
fn live_slurm_cairn_dag_launch_rejects_completed_root_with_incomplete_ancestor()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("kiln");
    std::fs::create_dir_all(&checkout).map_err(|err| err.to_string())?;

    write_change_with_tasks(&checkout, "extend-ci-triggers", 2, 3, &[])?;
    write_change_with_tasks(
        &checkout,
        "fence-trusted-workflow-effects",
        4,
        4,
        &["extend-ci-triggers"],
    )?;

    let db = dir.path().join("impl.sqlite");
    let enroll_path = dir.path().join("enrollment.json");
    let inv_path = dir.path().join("inventory.json");
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let cfg_json = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "coord",
        "listen": ["127.0.0.1:0"],
        "peers": {},
        "operators": ["coord"],
        "tailscale": "/bin/true",
        "implementer": { "database": db, "enrollment": enroll_path },
        "inventory": inv_path,
        "dispatch": { "enabled": false, "kinds": [] },
    });
    let config = crate::config::FleetConfig::from_json(cfg_json.to_string().as_bytes())?;
    let registry = crate::projects::ProjectRegistry::load(&config, &enrollment)?;
    registry
        .enroll(
            "onixresearch/kiln",
            Some("kiln"),
            Some(&checkout),
            crate::projects::ProjectMode::Dispatchable,
            1_000,
        )
        .map_err(|err| format!("{err:?}"))?;

    let bridge = crate::slurm::SlurmClusterBridge::new(None);
    let base_req = kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
        repository: "onixresearch/kiln".to_owned(),
        root_change_id: Some("fence-trusted-workflow-effects".to_owned()),
        agent_kind: Some("omp".to_owned()),
        partition: None,
        cpus: None,
        memory_mb: None,
        time_limit_minutes: None,
        dry_run: true,
    };

    // Dry-run inspection still succeeds for a completed root with incomplete prerequisites.
    let dry = crate::cairn_dag_slurm::launch_slurm_cairn_dag(
        &registry, &bridge, &base_req, "operator", 1_000,
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(dry.skipped_count, 1);
    assert_eq!(dry.nodes.len(), 2);

    // Live launch must fail closed with 409 cairn_dag_root_completed.
    let live_err = crate::cairn_dag_slurm::launch_slurm_cairn_dag(
        &registry,
        &bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            dry_run: false,
            ..base_req
        },
        "operator",
        1_000,
    )
    .err()
    .ok_or_else(|| "expected live launch of completed root to fail closed".to_owned())?;
    assert_eq!(live_err.status(), 409);
    assert_eq!(live_err.code(), "cairn_dag_root_completed");
    Ok(())
}
