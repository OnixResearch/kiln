fn build_grouped_profile(
    root: &std::path::Path,
    profile: &mut kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult {
    profile.bounds.max_projects = 4;
    let original = profile
        .projects
        .first()
        .ok_or_else(|| "fixture project missing".to_owned())?
        .clone();
    let extra = ["shared", "endpoint", "provider"].into_iter().map(|id| {
        let mut project = original.clone();
        project.id = id.into();
        project.label = format!("Public {id}");
        match id {
            "endpoint" => project.workflow.socket_path = root.join("other.sock"),
            "provider" => project.workflow.provider_profile_id = "another-provider".into(),
            _ => {}
        }
        project
    });
    profile.projects = std::iter::once(original.clone()).chain(extra).collect();
    Ok(())
}

fn is_shared_target(worker: &serde_json::Value) -> bool {
    let is_provider = worker.get("provider_profile_id")
        == Some(&serde_json::Value::String("reviewed-lattice".to_owned()));
    let is_platform =
        worker.get("platform") == Some(&serde_json::Value::String("linux-x86_64".to_owned()));
    let has_two_projects = worker
        .get("projects")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|projects| projects.len() == 2);
    is_provider && is_platform && has_two_projects
}

fn assert_worker_shape(worker: &serde_json::Value) -> crate::support::TestResult {
    assert_eq!(
        crate::support::client::field(worker, "status")?,
        "not_enrolled"
    );
    assert_eq!(
        crate::support::client::field(worker, "liveness")?,
        "unknown"
    );
    assert_eq!(
        crate::support::client::field(worker, "latest_run")?,
        &serde_json::Value::Null
    );
    let keys: std::collections::BTreeSet<_> = worker
        .as_object()
        .ok_or_else(|| "worker object missing".to_owned())?
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        std::collections::BTreeSet::from([
            "id",
            "provider_profile_id",
            "platform",
            "liveness",
            "status",
            "capacity",
            "projects",
            "latest_run",
        ])
    );
    Ok(())
}

fn assert_no_private_leaks(
    snapshot: &serde_json::Value,
    root: &std::path::Path,
) -> crate::support::TestResult {
    let encoded = serde_json::to_string(snapshot).map_err(crate::support::err)?;
    let root_text = root
        .to_str()
        .ok_or_else(|| "root path is not utf-8".to_owned())?;
    assert!(!encoded.contains(root_text));
    for private in [
        "socket_path",
        "repository_path",
        "allowed_user_ids",
        "argv",
        "operator.token",
        "worker.token",
        "reviewed-policy",
    ] {
        assert!(!encoded.contains(private), "leaked {private}");
    }
    Ok(())
}

fn assert_grouped_snapshot(
    snapshot: &serde_json::Value,
    root: &std::path::Path,
) -> crate::support::TestResult<Vec<serde_json::Value>> {
    assert_eq!(
        crate::support::client::field(snapshot, "schema")?,
        "kiln.web-workers.v1"
    );
    assert_eq!(crate::support::client::field(snapshot, "bounded")?, true);
    assert_eq!(
        crate::support::client::field(snapshot, "summary")?,
        &serde_json::json!({
            "targets": 3,
            "configured_slots": 4,
            "enrolled_slots": 0,
            "active": 0,
            "free_slots": 0,
            "queued": 0,
        })
    );
    let list = super::helpers::worker_list(snapshot)?;
    let ids = list
        .iter()
        .map(|worker| crate::support::client::field(worker, "id").cloned())
        .collect::<crate::support::TestResult<Vec<_>>>()?;
    let string_ids = ids
        .iter()
        .map(|id| {
            id.as_str()
                .ok_or_else(|| "worker id string missing".to_owned())
        })
        .collect::<crate::support::TestResult<Vec<_>>>()?;
    assert!(
        string_ids
            .windows(2)
            .all(|pair| matches!(pair, [left, right] if left < right))
    );
    for id in &string_ids {
        assert_eq!(id.len(), 64);
        assert!(id.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
    let shared = list
        .iter()
        .find(|worker| is_shared_target(worker))
        .ok_or_else(|| "shared target missing".to_owned())?;
    assert_eq!(
        crate::support::client::field(shared, "projects")?,
        &serde_json::json!([
            {"id": "fixture", "label": "Fixture", "enrolled": false, "active_run_ids": [], "queued": 0},
            {"id": "shared", "label": "Public shared", "enrolled": false, "active_run_ids": [], "queued": 0}
        ])
    );
    for worker in list {
        assert_worker_shape(worker)?;
    }
    assert_no_private_leaks(snapshot, root)?;
    Ok(ids)
}

fn assert_identity_invariance(
    root: &std::path::Path,
    mut profile: kiln_web_service::profile::ServiceProfile,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    expected_ids: &[serde_json::Value],
) -> crate::support::TestResult {
    // Config ordering, public labels, project identity, credentials, policy and
    // state location are not part of the target identity tuple.
    profile.projects.reverse();
    for project in &mut profile.projects {
        project.label = format!("{} renamed", project.label);
        project.id = format!("{}-renamed", project.id);
        project.workflow.policy_id = "changed-policy".into();
    }
    profile.operator_token_file = root.join("new-operator.token");
    profile.state_directory = root.join("independent-state");
    let mut engine = super::helpers::open_projects(profile, backend.clone())?;
    let changed = super::helpers::inventory(&mut engine)?;
    let changed_ids = super::helpers::worker_list(&changed)?
        .iter()
        .map(|worker| crate::support::client::field(worker, "id").cloned())
        .collect::<crate::support::TestResult<Vec<_>>>()?;
    assert_eq!(changed_ids, expected_ids);
    Ok(())
}

// r[verify kiln.dashboard.workers.inventory]
// r[verify kiln.dashboard.workers.inventory.scenario.grouping]
#[test]
fn inventory_groups_exact_bindings_with_stable_redacted_target_identity()
-> crate::support::TestResult {
    let (root, mut profile, _) = crate::support::env::fixture()?;
    build_grouped_profile(root.path(), &mut profile)?;
    // The pinned adapter admits only linux-x86_64; unsupported platforms
    // must fail before a target can appear in the inventory.
    let mut unsupported = profile.clone();
    unsupported
        .projects
        .first_mut()
        .ok_or_else(|| "unsupported project missing".to_owned())?
        .workflow
        .platform = "linux-aarch64".into();
    assert!(unsupported.admit().is_err());
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = super::helpers::open_projects(profile.clone(), backend.clone())?;
    let snapshot = super::helpers::inventory(&mut engine)?;
    let ids = assert_grouped_snapshot(&snapshot, root.path())?;
    let operator = crate::support::client::get(
        &mut engine,
        "/api/workers",
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(crate::support::client::value(&operator)?, snapshot);
    drop(engine);
    let mut reopened = super::helpers::open_projects(profile.clone(), backend.clone())?;
    assert_eq!(super::helpers::inventory(&mut reopened)?, snapshot);
    drop(reopened);
    assert_identity_invariance(root.path(), profile, &backend, &ids)?;
    assert_eq!(backend.lock().dispatches, 0);
    assert_eq!(backend.lock().recoveries, 0);
    Ok(())
}
