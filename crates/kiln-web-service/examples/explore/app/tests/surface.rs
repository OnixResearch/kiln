//! Integration checks for all synthetic cockpit, fleet, admission, and repository endpoints.

use std::os::unix::fs::PermissionsExt;

fn get_req(target: &str) -> crate::app::net::http::Request {
    crate::app::net::http::Request {
        method: "GET".into(),
        target: target.into(),
        body: Vec::new(),
    }
}

fn post_req(target: &str) -> crate::app::net::http::Request {
    crate::app::net::http::Request {
        method: "POST".into(),
        target: target.into(),
        body: Vec::new(),
    }
}

fn assert_examples_and_session(ws: &mut crate::app::runtime::Workspace) -> crate::app::Result {
    let examples_html = ws.route(&get_req("/examples"))?;
    assert_eq!(examples_html.status, 200);
    let html_str = String::from_utf8(examples_html.body)?;
    assert!(html_str.contains("Start here in 60 seconds"));
    assert!(html_str.contains("1.1 Factory"));
    assert!(html_str.contains("/?page=overview"));
    assert!(html_str.contains("2.2 Runs &amp; Evidence"));
    assert!(html_str.contains("/?page=runs"));
    assert!(html_str.contains("2.3 Code Review &amp; Queue"));
    assert!(html_str.contains("/?page=code-review"));

    let catalog_resp = ws.route(&get_req("/examples.json"))?;
    assert_eq!(catalog_resp.status, 200);
    let catalog: serde_json::Value = serde_json::from_slice(&catalog_resp.body)?;
    assert_eq!(catalog.get("synthetic"), Some(&serde_json::json!(true)));
    let workspace_id = catalog
        .get("workspace")
        .and_then(serde_json::Value::as_str)
        .ok_or("catalog missing workspace")?;
    let named = catalog
        .get("examples")
        .and_then(serde_json::Value::as_array)
        .ok_or("catalog missing examples")?
        .iter()
        .find(|ex| ex.get("case_id").and_then(serde_json::Value::as_str) == Some("case.run.failed"))
        .ok_or("case.run.failed missing")?;
    let recipe_rev = named
        .pointer("/recipe/revision")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing recipe revision")?;
    let case_resp = ws.route(&get_req(&format!(
        "/examples/cases/case.run.failed?recipe={recipe_rev}&workspace={workspace_id}"
    )))?;
    assert_eq!(case_resp.status, 200);

    let session_resp = ws.route(&get_req("/api/session"))?;
    assert_eq!(session_resp.status, 200);
    let session: serde_json::Value = serde_json::from_slice(&session_resp.body)?;
    assert_eq!(
        session.get("feeds_configured"),
        Some(&serde_json::json!(false))
    );

    let projects_resp = ws.route(&get_req("/api/projects"))?;
    assert_eq!(projects_resp.status, 200);
    let projects: serde_json::Value = serde_json::from_slice(&projects_resp.body)?;
    let enrolled_repo = projects
        .pointer("/enrolled/0/repository")
        .and_then(serde_json::Value::as_str)
        .ok_or("enrolled project missing repository")?;
    assert_eq!(
        enrolled_repo,
        crate::data::SYNTHETIC_PROJECT_REPOSITORY_LABEL
    );
    assert!(!enrolled_repo.contains("/tmp/"));
    Ok(())
}

fn assert_events_and_attention(ws: &mut crate::app::runtime::Workspace) -> crate::app::Result {
    let events_resp = ws.route(&get_req("/api/events"))?;
    assert_eq!(events_resp.status, 200);
    assert_eq!(events_resp.content_type, "text/event-stream");
    let events_text = String::from_utf8(events_resp.body)?;
    assert!(events_text.contains("event: ready\n"));
    assert!(events_text.contains("event: ci\n"));
    assert!(events_text.contains("event: fleet\n"));
    assert!(events_text.contains("event: repositories\n"));
    assert_eq!(
        ws.route(&get_req("/api/events?channels=bogus"))?.status,
        400
    );
    assert_eq!(ws.route(&post_req("/api/events"))?.status, 405);

    let attention_resp = ws.route(&get_req("/api/implementation/attention"))?;
    assert_eq!(attention_resp.status, 200);
    let attention: serde_json::Value = serde_json::from_slice(&attention_resp.body)?;
    assert_eq!(
        attention.get("schema"),
        Some(&serde_json::json!(crate::data::ATTENTION_SCHEMA))
    );
    assert_eq!(attention.get("synthetic"), Some(&serde_json::json!(true)));
    assert!(
        attention
            .get("items")
            .and_then(serde_json::Value::as_array)
            .ok_or("attention items not array")?
            .len()
            >= 3
    );
    assert_eq!(
        ws.route(&get_req("/api/implementation/attention?bad=1"))?
            .status,
        400
    );
    Ok(())
}

fn assert_fleet_core(ws: &mut crate::app::runtime::Workspace) -> crate::app::Result {
    let claims_resp = ws.route(&get_req("/api/fleet/claims?include=foreign,expired"))?;
    assert_eq!(claims_resp.status, 200);
    let claims: serde_json::Value = serde_json::from_slice(&claims_resp.body)?;
    assert_eq!(claims.get("synthetic"), Some(&serde_json::json!(true)));
    assert!(
        !claims
            .get("claims")
            .and_then(serde_json::Value::as_array)
            .ok_or("claims not array")?
            .is_empty()
    );
    assert!(
        !claims
            .get("foreign_claims")
            .and_then(serde_json::Value::as_array)
            .ok_or("foreign_claims not array")?
            .is_empty()
    );
    assert!(
        !claims
            .get("expired_claims")
            .and_then(serde_json::Value::as_array)
            .ok_or("expired_claims not array")?
            .is_empty()
    );
    assert_eq!(ws.route(&get_req("/api/fleet/claims"))?.status, 200);
    assert_eq!(
        ws.route(&get_req("/api/fleet/claims?include=bogus"))?
            .status,
        400
    );

    let dispatch_resp = ws.route(&get_req("/api/fleet/dispatch/status"))?;
    assert_eq!(dispatch_resp.status, 200);
    let dispatch: serde_json::Value = serde_json::from_slice(&dispatch_resp.body)?;
    assert_eq!(dispatch.get("state"), Some(&serde_json::json!("running")));
    assert_eq!(dispatch.get("synthetic"), Some(&serde_json::json!(true)));

    let attempts_resp = ws.route(&get_req("/api/fleet/attempts"))?;
    assert_eq!(attempts_resp.status, 200);
    let attempts: serde_json::Value = serde_json::from_slice(&attempts_resp.body)?;
    let attempt_id = attempts
        .pointer("/attempts/0/attempt")
        .and_then(serde_json::Value::as_str)
        .ok_or("attempt id missing")?;
    assert!(crate::app::is_hex64(attempt_id));
    assert_eq!(
        ws.route(&get_req(&format!("/api/fleet/attempts/{attempt_id}/pane")))?
            .status,
        200
    );
    assert_eq!(ws.route(&get_req("/api/fleet/decisions"))?.status, 200);
    assert_eq!(ws.route(&get_req("/api/fleet/health"))?.status, 200);
    Ok(())
}

fn assert_fleet_work_and_swarms(ws: &mut crate::app::runtime::Workspace) -> crate::app::Result {
    let work_resp = ws.route(&get_req("/api/fleet/work"))?;
    assert_eq!(work_resp.status, 200);
    let work: serde_json::Value = serde_json::from_slice(&work_resp.body)?;
    assert_eq!(work.get("ready_unclaimed"), Some(&serde_json::json!(1)));
    assert_eq!(
        work.pointer("/ranked/0/identity")
            .and_then(serde_json::Value::as_str),
        Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );
    assert_eq!(
        work.pointer("/ranked/0/interactive"),
        Some(&serde_json::Value::Bool(true))
    );

    let gm_resp = ws.route(&get_req("/api/fleet/placement/guest-move"))?;
    assert_eq!(gm_resp.status, 200);
    let gm: serde_json::Value = serde_json::from_slice(&gm_resp.body)?;
    assert_eq!(
        gm.get("schema"),
        Some(&serde_json::json!(crate::data::GUEST_MOVE_OVERVIEW_SCHEMA))
    );
    assert_eq!(gm.get("available"), Some(&serde_json::json!(false)));

    let swarms_resp = ws.route(&get_req("/api/fleet/swarms"))?;
    assert_eq!(swarms_resp.status, 200);
    let swarms: serde_json::Value = serde_json::from_slice(&swarms_resp.body)?;
    let swarm_id = swarms
        .pointer("/swarms/0/identity")
        .and_then(serde_json::Value::as_str)
        .ok_or("swarm id missing")?;
    assert_eq!(
        ws.route(&get_req(&format!("/api/fleet/swarms/{swarm_id}")))?
            .status,
        200
    );
    let graph_resp = ws.route(&get_req(&format!(
        "/api/fleet/swarms/{swarm_id}/graph?up_to_seq=2"
    )))?;
    assert_eq!(graph_resp.status, 200);
    let graph: serde_json::Value = serde_json::from_slice(&graph_resp.body)?;
    assert_eq!(
        graph.pointer("/graph/up_to_seq"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(ws.route(&get_req("/api/fleet/events"))?.status, 200);
    Ok(())
}

fn assert_admission_campaigns_and_repos(
    ws: &mut crate::app::runtime::Workspace,
) -> crate::app::Result {
    let adm_resp = ws.route(&get_req("/api/implementation/admission"))?;
    assert_eq!(adm_resp.status, 200);
    let adm: serde_json::Value = serde_json::from_slice(&adm_resp.body)?;
    assert_eq!(
        adm.get("schema"),
        Some(&serde_json::json!(crate::data::ADMISSION_SCHEMA))
    );
    assert_eq!(adm.get("configured"), Some(&serde_json::json!(true)));
    assert!(
        !adm.get("accounts")
            .and_then(serde_json::Value::as_array)
            .ok_or("accounts missing")?
            .is_empty()
    );

    let camps_resp = ws.route(&get_req("/api/implementation/campaigns"))?;
    assert_eq!(camps_resp.status, 200);
    let camps: serde_json::Value = serde_json::from_slice(&camps_resp.body)?;
    assert_eq!(
        camps.get("schema"),
        Some(&serde_json::json!(crate::data::CAMPAIGN_INDEX_SCHEMA))
    );
    assert_eq!(
        camps
            .pointer("/campaigns/0/campaign_id")
            .and_then(serde_json::Value::as_str),
        Some(crate::state::camp::SELECTED_ID)
    );
    let camp_detail = ws.route(&get_req(&format!(
        "/api/implementation/campaigns?campaign={}",
        crate::state::camp::SELECTED_ID
    )))?;
    assert_eq!(camp_detail.status, 200);

    let repos_resp = ws.route(&get_req("/api/repositories"))?;
    assert_eq!(repos_resp.status, 200);
    let repos: serde_json::Value = serde_json::from_slice(&repos_resp.body)?;
    assert_eq!(
        repos.get("schema"),
        Some(&serde_json::json!(crate::data::REPOSITORIES_SCHEMA))
    );
    assert_eq!(repos.pointer("/summary/total"), Some(&serde_json::json!(3)));
    assert_eq!(
        ws.route(&post_req("/api/repositories/refresh"))?.status,
        200
    );
    Ok(())
}

#[test]
fn simulated_cockpit_fleet_admission_and_repo_routes_return_200_valid_payloads()
-> crate::app::Result {
    let root = tempfile::tempdir()?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    let mut ws = crate::app::runtime::Workspace::seed(root.path(), 18787)?;
    assert_examples_and_session(&mut ws)?;
    assert_events_and_attention(&mut ws)?;
    assert_fleet_core(&mut ws)?;
    assert_fleet_work_and_swarms(&mut ws)?;
    assert_admission_campaigns_and_repos(&mut ws)?;
    Ok(())
}
