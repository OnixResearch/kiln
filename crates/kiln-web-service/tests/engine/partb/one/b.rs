struct MismatchedGap<'a> {
    older_id: &'a str,
    newer_id: &'a str,
    before: &'a serde_json::Value,
    older_rev: &'a str,
    newer_rev: &'a str,
}

fn send_deleted_push(
    engine: &mut kiln_web_service::engine::Engine,
    delivery: &str,
) -> crate::support::TestResult<String> {
    let deleted = serde_json::json!({
        "repository": super::super::common::helpers::repository(),
        "ref": "refs/heads/main",
        "after": "0".repeat(40),
        "deleted": true
    });
    let body = serde_json::to_vec(&deleted).map_err(crate::support::err)?;
    let headers = super::super::common::helpers::signed(delivery, "push", &body)?;
    let ignored = engine
        .automation_trigger("github", &headers, &body)
        .map_err(crate::support::err)?;
    assert_eq!(ignored.status, 202);
    let source = crate::support::client::value(&ignored)?;
    assert_eq!(
        super::super::common::helpers::at(&source, "/status"),
        "ignored"
    );
    super::super::common::helpers::at(&source, "/id")
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "source id missing".to_owned())
}

fn start_matching_manual(
    engine: &mut kiln_web_service::engine::Engine,
    source_id: &str,
) -> crate::support::TestResult<(String, serde_json::Value)> {
    let request_id = format!("automation-{}", blake3::hash(source_id.as_bytes()).to_hex());
    let manual = crate::support::client::call(
        engine,
        "POST",
        "/api/runs",
        serde_json::json!({
            "project_id": "fixture",
            "request_id": request_id,
            "reference": "refs/heads/main",
            "source_registration": "github"
        }),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(manual.status, 201);
    let manual_json = crate::support::client::value(&manual)?;
    let manual_id = super::super::common::helpers::at(&manual_json, "/id")
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "manual id missing".to_owned())?;
    let before = super::super::common::ops::get_run(engine, &manual_id)?;
    Ok((manual_id, before))
}

#[test]
fn ignored_trigger_source_cannot_reclassify_a_matching_manual_start() -> crate::support::TestResult
{
    let (root, profile, revision) = crate::support::env::fixture()?;
    let mut automation = super::super::common::helpers::policy(root.path())?;
    automation
        .triggers
        .first_mut()
        .ok_or_else(|| "trigger missing".to_owned())?
        .supersede_queued = true;
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let source_id = send_deleted_push(&mut engine, "00000000-0000-4000-8000-000000000055")?;
    let (manual_id, before) = start_matching_manual(&mut engine, &source_id)?;
    let next = super::super::common::helpers::advance(&profile, "after-ignored-source")?;
    let newer = super::super::common::ops::trigger_push(
        &mut engine,
        "00000000-0000-4000-8000-000000000056",
        &next,
    )?;
    assert_eq!(newer.status, 202);
    super::super::common::helpers::tick(&mut engine)?;
    let after = super::super::common::ops::get_run(&mut engine, &manual_id)?;
    assert_eq!(
        super::super::common::helpers::at(&after, "/outcome"),
        super::super::common::helpers::at(&before, "/outcome")
    );
    assert_eq!(
        super::super::common::helpers::at(&after, "/phase"),
        super::super::common::helpers::at(&before, "/phase")
    );
    assert_eq!(
        super::super::common::helpers::at(&after, "/source_revision"),
        serde_json::json!(revision)
    );
    let newest = super::super::common::ops::get_run(
        &mut engine,
        &super::super::common::helpers::run_id(&newer)?,
    )?;
    assert_eq!(
        super::super::common::helpers::at(&newest, "/phase"),
        "queued"
    );
    assert_eq!(
        super::super::common::helpers::at(&newest, "/source_revision"),
        serde_json::json!(next)
    );
    assert_eq!(backend.lock().controls, 0);
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

fn assert_mismatched_gap_preserved(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    gap: &MismatchedGap<'_>,
) -> crate::support::TestResult {
    for is_replay_pending in [false, true] {
        if is_replay_pending {
            super::super::common::helpers::tick(engine)?;
        }
        let unchanged = super::super::common::ops::get_run(engine, gap.older_id)?;
        assert_eq!(
            super::super::common::helpers::at(&unchanged, "/phase"),
            super::super::common::helpers::at(gap.before, "/phase")
        );
        assert_eq!(
            super::super::common::helpers::at(&unchanged, "/outcome"),
            super::super::common::helpers::at(gap.before, "/outcome")
        );
        assert_eq!(
            super::super::common::helpers::at(&unchanged, "/source_revision"),
            serde_json::json!(gap.older_rev)
        );
        let latest = super::super::common::ops::get_run(engine, gap.newer_id)?;
        assert_eq!(
            super::super::common::helpers::at(&latest, "/phase"),
            "queued"
        );
        assert_eq!(
            super::super::common::helpers::at(&latest, "/source_revision"),
            serde_json::json!(gap.newer_rev)
        );
        assert_eq!(backend.lock().controls, 0);
        assert_eq!(backend.lock().dispatches, 1);
    }
    Ok(())
}

#[test]
fn persisted_trigger_start_gap_with_mismatched_fingerprint_fails_closed()
-> crate::support::TestResult {
    let (root, profile, revision) = crate::support::env::fixture()?;
    let mut automation = super::super::common::helpers::policy(root.path())?;
    automation
        .triggers
        .first_mut()
        .ok_or_else(|| "trigger missing".to_owned())?
        .supersede_queued = true;
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation.clone())
        .map_err(crate::support::err)?;
    let first = super::super::common::ops::trigger_push(
        &mut engine,
        "00000000-0000-4000-8000-000000000053",
        &revision,
    )?;
    assert_eq!(first.status, 202);
    let source_id =
        super::super::common::helpers::at(&crate::support::client::value(&first)?, "/id")
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "source id missing".to_owned())?;
    let older_id = super::super::common::helpers::run_id(&first)?;
    let before = super::super::common::ops::get_run(&mut engine, &older_id)?;
    drop(engine);
    super::super::common::helpers::retain_trigger_start_gap(root.path(), &source_id, true)?;
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let next = super::super::common::helpers::advance(&profile, "after-mismatched-start")?;
    let newer = super::super::common::ops::trigger_push(
        &mut engine,
        "00000000-0000-4000-8000-000000000054",
        &next,
    )?;
    assert_eq!(newer.status, 202);
    let newer_id = super::super::common::helpers::run_id(&newer)?;
    assert_mismatched_gap_preserved(
        &mut engine,
        &backend,
        &MismatchedGap {
            older_id: &older_id,
            newer_id: &newer_id,
            before: &before,
            older_rev: &revision,
            newer_rev: &next,
        },
    )
}
