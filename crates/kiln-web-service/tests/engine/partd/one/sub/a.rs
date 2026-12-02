fn assert_enrolled_views(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult {
    let projects_resp = crate::support::client::get(
        engine,
        "/api/projects",
        kiln_web_service::engine::Role::Operator,
    )?;
    let projects = crate::support::client::value(&projects_resp)?;
    let enrolled = crate::support::client::field(&projects, "enrolled")?
        .as_array()
        .ok_or_else(|| "enrolled missing".to_owned())?;
    let first_enrolled = enrolled
        .first()
        .ok_or_else(|| "first enrolled missing".to_owned())?;
    let key = crate::support::client::field(first_enrolled, "repository_key")?.clone();
    for item in enrolled {
        assert_eq!(crate::support::client::field(item, "repository_key")?, &key);
    }
    assert_eq!(
        projects.pointer("/enrolled/0/scope/root"),
        Some(&serde_json::json!("crates/a"))
    );
    assert_eq!(
        projects.pointer("/enrolled/0/scope/graphs"),
        Some(&serde_json::json!(["cargo"]))
    );
    assert_eq!(
        projects.pointer("/enrolled/3/scope"),
        Some(&serde_json::Value::Null)
    );
    let triggers_resp = crate::support::client::get(
        engine,
        "/api/automation",
        kiln_web_service::engine::Role::Operator,
    )?;
    let triggers = crate::support::client::value(&triggers_resp)?;
    assert_eq!(
        triggers.pointer("/triggers/1/scope/root"),
        Some(&serde_json::json!("crates/b"))
    );
    Ok(())
}

fn assert_first_push(
    engine: &mut kiln_web_service::engine::Engine,
    backends: &super::super::helpers::BackendMap,
    first: &str,
    ids: &[&str],
) -> crate::support::TestResult {
    // First push of the reference: no recorded base, so every project runs.
    let (headers, body) = super::events::push_event("00000000-0000-4000-8000-00000000a001", first)?;
    let response = engine
        .automation_trigger("push-a", &headers, &body)
        .map_err(crate::support::err)?;
    assert_eq!(response.status, 202);
    for id in ids {
        assert_eq!(
            super::helpers::dispatch_count(backends, id)?,
            1,
            "{id} runs on no_base"
        );
    }
    let sources = super::helpers::automation_sources(engine)?;
    let a_source = super::helpers::latest_source(&sources, "a")?;
    let a_run = crate::support::client::str_field(a_source, "run_id")?.to_owned();
    let a = super::helpers::run_view(engine, &a_run)?;
    assert_eq!(
        a.pointer("/affected/changed"),
        Some(&serde_json::json!({"fallback": "no_base"}))
    );
    assert_eq!(
        a.pointer("/affected/reasons/0/kind"),
        Some(&serde_json::json!("fallback"))
    );
    assert_eq!(
        a.pointer("/project_root"),
        Some(&serde_json::json!("crates/a"))
    );
    assert!(
        a.pointer("/scope_identity")
            .is_some_and(serde_json::Value::is_string)
    );
    Ok(())
}

fn assert_second_push_decisions(
    engine: &mut kiln_web_service::engine::Engine,
    backends: &super::super::helpers::BackendMap,
    headers: &kiln_adapter_github::events::DeliveryHeaders,
    body: &[u8],
) -> crate::support::TestResult<(Vec<serde_json::Value>, serde_json::Value)> {
    let response = engine
        .automation_trigger("push-c", headers, body)
        .map_err(crate::support::err)?;
    assert_eq!(response.status, 202);
    let received = crate::support::client::value(&response)?;
    assert_eq!(
        crate::support::client::field(&received, "status")?,
        &serde_json::json!("skipped")
    );
    assert_eq!(
        crate::support::client::field(&received, "run_id")?,
        &serde_json::Value::Null
    );
    for (id, runs) in [("a", 2), ("b", 2), ("c", 1), ("whole", 2)] {
        assert_eq!(
            super::helpers::dispatch_count(backends, id)?,
            runs,
            "{id} dispatch count"
        );
    }
    let sources = super::helpers::automation_sources(engine)?;
    // The automation view lists sources newest first.
    let skipped = super::helpers::latest_source(&sources, "c")?;
    assert_eq!(
        crate::support::client::field(skipped, "status")?,
        &serde_json::json!("skipped")
    );
    assert_eq!(
        super::helpers::decision_reasons(skipped, "c")?,
        serde_json::json!({"project_id": "c", "outcome": "skipped", "reason": "no_changes_in_scope"})
    );
    assert_eq!(
        super::helpers::decision_reasons(skipped, "a")?.pointer("/reasons/0/kind"),
        Some(&serde_json::json!("path"))
    );
    assert_eq!(
        super::helpers::decision_reasons(skipped, "whole")?.pointer("/reasons/0/kind"),
        Some(&serde_json::json!("unscoped"))
    );
    let graph = super::helpers::decision_reasons(skipped, "b")?
        .pointer("/reasons/0")
        .cloned()
        .ok_or_else(|| "graph reason missing".to_owned())?;
    assert_eq!(
        crate::support::client::field(&graph, "kind")?,
        &serde_json::json!("graph")
    );
    assert_eq!(
        crate::support::client::field(&graph, "graph")?,
        &serde_json::json!("cargo")
    );
    Ok((sources, graph))
}

fn assert_second_push_runs(
    engine: &mut kiln_web_service::engine::Engine,
    sources: &[serde_json::Value],
    graph: &serde_json::Value,
) -> crate::support::TestResult<String> {
    let skipped = super::helpers::latest_source(sources, "c")?;
    let b_run =
        crate::support::client::str_field(super::helpers::latest_source(sources, "b")?, "run_id")?
            .to_owned();
    let b = super::helpers::run_view(engine, &b_run)?;
    assert_eq!(
        b.pointer("/affected/changed"),
        Some(&serde_json::json!({"exact_count": 1}))
    );
    assert_eq!(b.pointer("/affected/reasons/0"), Some(graph));
    assert_eq!(
        b.pointer("/affected/set_identity"),
        skipped.pointer("/affected/identity")
    );
    let whole_run = crate::support::client::str_field(
        super::helpers::latest_source(sources, "whole")?,
        "run_id",
    )?
    .to_owned();
    assert!(
        super::helpers::run_view(engine, &whole_run)?
            .get("project_root")
            .is_none()
    );
    Ok(b_run)
}

fn assert_replay_restart_and_manual(
    profile: kiln_web_service::profile::ServiceProfile,
    policy: kiln_web_service::automation::AutomationProfile,
    b_run: &str,
    graph: &serde_json::Value,
) -> crate::support::TestResult {
    let (mut engine, _) = super::super::helpers::open_projects(profile)?;
    engine
        .configure_automation(policy)
        .map_err(crate::support::err)?;
    assert_eq!(
        super::helpers::run_view(&mut engine, b_run)?.pointer("/affected/reasons/0"),
        Some(graph)
    );
    // Manual runs keep today's behaviour: scoped projects record no_base only.
    let manual_resp = crate::support::client::call(
        &mut engine,
        "POST",
        "/api/runs",
        serde_json::json!({"project_id": "c", "request_id": "manual-c"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    let manual = crate::support::client::value(&manual_resp)?;
    assert_eq!(
        manual.pointer("/affected/changed"),
        Some(&serde_json::json!({"fallback": "no_base"}))
    );
    let unscoped_resp = crate::support::client::call(
        &mut engine,
        "POST",
        "/api/runs",
        serde_json::json!({"project_id": "whole", "request_id": "manual-whole"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    let unscoped = crate::support::client::value(&unscoped_resp)?;
    assert!(unscoped.get("affected").is_none());
    assert!(unscoped.get("scope_identity").is_none());
    Ok(())
}

// r[verify kiln.monorepo.dispatch]
// r[verify kiln.monorepo.affected.scenario.graph]
// r[verify kiln.monorepo.affected.scenario.fallback]
#[test]
fn push_dispatches_only_affected_projects_and_records_skipped_ones() -> crate::support::TestResult {
    let root = tempfile::tempdir().map_err(crate::support::err)?;
    let (repository, first) = super::super::helpers::workspace_repository(root.path())?;
    let path = repository
        .workdir()
        .ok_or_else(|| "workdir missing".to_owned())?
        .to_path_buf();
    let profile = super::super::helpers::monorepo_profile(root.path(), &path)?;
    let (mut engine, backends) = super::super::helpers::open_projects(profile.clone())?;
    let ids = ["a", "b", "c", "whole"];
    for id in ids {
        super::helpers::enroll_project(&mut engine, id)?;
    }
    let policy = super::events::automation(root.path(), &ids)?;
    engine
        .configure_automation(policy.clone())
        .map_err(crate::support::err)?;
    assert_enrolled_views(&mut engine)?;
    assert_first_push(&mut engine, &backends, &first, &ids)?;
    // A change only under crate a: a by path, b by graph, c skipped, whole unscoped.
    let second = super::super::helpers::commit_files(
        &repository,
        &[("crates/a/src/lib.rs", "pub fn a() { }\n")],
        "a",
    )?;
    let (headers, body) =
        super::events::push_event("00000000-0000-4000-8000-00000000a002", &second)?;
    let (sources, graph) = assert_second_push_decisions(&mut engine, &backends, &headers, &body)?;
    let b_run = assert_second_push_runs(&mut engine, &sources, &graph)?;
    // Replays never dispatch again; restart keeps every retained decision.
    let replay = engine
        .automation_trigger("push-a", &headers, &body)
        .map_err(crate::support::err)?;
    assert_eq!(replay.status, 409);
    drop(engine);
    assert_replay_restart_and_manual(profile, policy, &b_run, &graph)?;
    Ok(())
}
