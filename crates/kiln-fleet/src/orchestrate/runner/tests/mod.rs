//! Unit tests for the dispatch runner helpers.

mod autonomous;
mod boot_env;
mod routing;

pub(super) fn machine(
    label: &str,
    has_repository: bool,
    slots: u32,
) -> kiln_adapter_herdr::HerdrMachine {
    kiln_adapter_herdr::HerdrMachine {
        label: label.into(),
        herdr_machine: None,
        ssh_target: Some(format!("kiln@{label}")),
        worktree_root: "/srv/worktrees".into(),
        repositories: if has_repository {
            std::collections::BTreeMap::from([("OnixResearch/kiln".into(), "/srv/kiln".into())])
        } else {
            std::collections::BTreeMap::new()
        },
        agents: vec![kiln_adapter_herdr::AgentSlots {
            kind: kiln_adapter_herdr::AgentKind::Omp,
            slots,
            args: vec![],
        }],
    }
}

pub(super) fn inventory() -> kiln_adapter_herdr::HerdrInventory {
    kiln_adapter_herdr::HerdrInventory {
        schema: kiln_adapter_herdr::INVENTORY_SCHEMA.into(),
        executable: "/bin/herdr".into(),
        backend: None,
        session: "kiln".into(),
        environment: kiln_adapter_herdr::HerdrEnvironment {
            home: "/home/kiln".into(),
            path: "/bin".into(),
            xdg_runtime_dir: None,
            xdg_config_home: None,
            ssh_auth_sock: None,
        },
        timeout_ms: 1_000,
        start_timeout_ms: 1_000,
        max_output_bytes: 4_096,
        machines: vec![machine("aspen1", false, 4), machine("aspen3", true, 2)],
    }
}

#[test]
// r[verify kiln.fleet.capture]
fn handoffs_are_fetched_through_the_ssh_target_even_on_the_coordinator() {
    let path = "/srv/worktrees/aaaaaaaaaaaa";
    let mut local = machine("britton-desktop", true, 1);
    assert_eq!(
        super::helpers::format::fetch_location(&local, "britton-desktop", path),
        Ok(format!("kiln@britton-desktop:{path}"))
    );
    assert_eq!(
        super::helpers::format::fetch_location(
            &machine("aspen3", true, 1),
            "britton-desktop",
            path,
        ),
        Ok(format!("kiln@aspen3:{path}"))
    );
    local.ssh_target = None;
    assert_eq!(
        super::helpers::format::fetch_location(&local, "britton-desktop", path),
        Ok(path.to_owned())
    );
    let mut remote = machine("aspen3", true, 1);
    remote.ssh_target = None;
    assert!(super::helpers::format::fetch_location(&remote, "britton-desktop", path).is_err());
}

#[test]
fn statuses_map_one_to_one_and_missing_agents_are_gone() {
    assert_eq!(
        super::core_observation(kiln_adapter_herdr::AgentObservation::Gone),
        kiln_fleet_core::Observation::Gone
    );
    for (herdr, core) in [
        (
            kiln_adapter_herdr::AgentStatus::Idle,
            kiln_fleet_core::AgentStatus::Idle,
        ),
        (
            kiln_adapter_herdr::AgentStatus::Working,
            kiln_fleet_core::AgentStatus::Working,
        ),
        (
            kiln_adapter_herdr::AgentStatus::Blocked,
            kiln_fleet_core::AgentStatus::Blocked,
        ),
        (
            kiln_adapter_herdr::AgentStatus::Done,
            kiln_fleet_core::AgentStatus::Done,
        ),
        (
            kiln_adapter_herdr::AgentStatus::Unknown,
            kiln_fleet_core::AgentStatus::Unknown,
        ),
    ] {
        assert_eq!(
            super::core_observation(kiln_adapter_herdr::AgentObservation::Status(herdr)),
            kiln_fleet_core::Observation::Status { status: core }
        );
    }
}

#[test]
fn workspace_identity_binds_every_field() -> Result<(), String> {
    let attempt =
        kiln_types::ContentId::from_blake3_hex("a".repeat(64)).map_err(|error| error.message)?;
    let base = super::workspace_identity(&super::WorkspaceIdentityInput {
        attempt: &attempt,
        fence: 1,
        machine: "aspen3",
        path: "/w/a",
        branch: "b",
        base: "c",
    });
    assert!(base.is_ok());
    let variants = [
        (2, "aspen3", "/w/a", "b", "c"),
        (1, "aspen1", "/w/a", "b", "c"),
        (1, "aspen3", "/w/b", "b", "c"),
        (1, "aspen3", "/w/a", "x", "c"),
        (1, "aspen3", "/w/a", "b", "d"),
    ];
    for (fence, host, path, branch, commit) in variants {
        let other = super::workspace_identity(&super::WorkspaceIdentityInput {
            attempt: &attempt,
            fence,
            machine: host,
            path,
            branch,
            base: commit,
        });
        assert_ne!(other, base);
    }
    Ok(())
}

#[test]
fn bounded_deferred_log_fields_stays_admissible_for_large_backlog() {
    let large_backlog: Vec<(String, String)> = (0..400_u32)
        .map(|idx| {
            (
                format!("{idx:064x}"),
                "work has no exact git base commit".to_owned(),
            )
        })
        .collect();
    assert_eq!(
        crate::log::admit_log_fields(
            "info",
            "dispatch.deferred",
            &serde_json::json!({ "deferred": large_backlog }),
        ),
        Err(crate::log::LogAdmissionError::FieldOverBound)
    );
    let bounded = super::bounded_deferred_log_fields(&large_backlog);
    assert_eq!(bounded.get("total"), Some(&serde_json::json!(400)));
    assert_eq!(bounded.get("truncated"), Some(&serde_json::json!(true)));
    assert_eq!(
        bounded.pointer("/reasons/work has no exact git base commit"),
        Some(&serde_json::json!(400))
    );
    assert_eq!(
        bounded
            .get("deferred")
            .and_then(|v| v.as_array())
            .map(Vec::len),
        Some(super::helpers::constants::MAX_LOGGED_DEFERRED_ITEMS)
    );
    assert!(
        crate::log::admit_log_fields("info", "dispatch.deferred", &bounded).is_ok(),
        "bounded dispatch.deferred payload must pass log admission"
    );
}
