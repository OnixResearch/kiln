struct GapContext {
    source_id: String,
    older_id: String,
    before: serde_json::Value,
    is_queued: bool,
}

struct ReplayExpectation<'a> {
    ctx: &'a GapContext,
    newer_id: &'a str,
    latest: &'a serde_json::Value,
    next: &'a str,
}

fn setup_gap_before_restart(
    engine: &mut kiln_web_service::engine::Engine,
    revision: &str,
    is_queued: bool,
) -> crate::support::TestResult<GapContext> {
    if is_queued {
        assert_eq!(
            crate::support::client::start(engine, "gap-blocker")?.status,
            201
        );
    }
    let first = super::super::common::ops::trigger_push(
        engine,
        "00000000-0000-4000-8000-000000000051",
        revision,
    )?;
    assert_eq!(first.status, 202);
    let source_id =
        super::super::common::helpers::at(&crate::support::client::value(&first)?, "/id")
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "source id missing".to_owned())?;
    let older_id = super::super::common::helpers::run_id(&first)?;
    let before = super::super::common::ops::get_run(engine, &older_id)?;
    assert_eq!(
        super::super::common::helpers::at(&before, "/phase") == "queued",
        is_queued
    );
    Ok(GapContext {
        source_id,
        older_id,
        before,
        is_queued,
    })
}

fn verify_gap_after_restart(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    ctx: &GapContext,
    next: &str,
) -> crate::support::TestResult {
    let newer = super::super::common::ops::trigger_push(
        engine,
        "00000000-0000-4000-8000-000000000052",
        next,
    )?;
    assert_eq!(newer.status, 202);
    let newer_id = super::super::common::helpers::run_id(&newer)?;
    let cancelled = super::super::common::ops::get_run(engine, &ctx.older_id)?;
    assert_eq!(
        super::super::common::helpers::at(&cancelled, "/outcome"),
        "Cancelled"
    );
    assert_eq!(
        super::super::common::helpers::at(&cancelled, "/error_code"),
        "superseded"
    );
    assert_eq!(
        super::super::common::helpers::at(&cancelled, "/superseded_by"),
        serde_json::json!(newer_id)
    );
    assert_eq!(
        super::super::common::helpers::at(&cancelled, "/superseded_revision"),
        serde_json::json!(next)
    );
    let latest = super::super::common::ops::get_run(engine, &newer_id)?;
    assert_eq!(
        super::super::common::helpers::at(&latest, "/phase"),
        "queued"
    );
    assert_eq!(
        super::super::common::helpers::at(&latest, "/source_revision"),
        serde_json::json!(next)
    );
    let older_ordinal = super::super::common::helpers::at(&ctx.before, "/ordinal")
        .as_u64()
        .ok_or_else(|| "older ordinal missing".to_owned())?;
    let newer_ordinal = super::super::common::helpers::at(&latest, "/ordinal")
        .as_u64()
        .ok_or_else(|| "newer ordinal missing".to_owned())?;
    assert!(older_ordinal < newer_ordinal);
    assert_eq!(backend.lock().controls, usize::from(!ctx.is_queued));
    verify_gap_replay(
        engine,
        backend,
        &ReplayExpectation {
            ctx,
            newer_id: &newer_id,
            latest: &latest,
            next,
        },
    )
}

fn verify_gap_replay(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    expected: &ReplayExpectation<'_>,
) -> crate::support::TestResult {
    super::super::common::helpers::tick(engine)?;
    let after_replay = super::super::common::ops::get_run(engine, expected.newer_id)?;
    assert_eq!(
        super::super::common::helpers::at(&after_replay, "/phase"),
        "queued"
    );
    assert_eq!(
        super::super::common::helpers::at(&after_replay, "/outcome"),
        super::super::common::helpers::at(expected.latest, "/outcome")
    );
    assert_eq!(
        super::super::common::helpers::at(&after_replay, "/source_revision"),
        serde_json::json!(expected.next)
    );
    let status = super::super::common::ops::get_automation(engine)?;
    let sources = status
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "sources missing".to_owned())?;
    let replayed = sources
        .iter()
        .find(|source| {
            super::super::common::helpers::at(source, "/id")
                == serde_json::json!(expected.ctx.source_id)
        })
        .ok_or_else(|| "replayed source missing".to_owned())?;
    assert_eq!(
        super::super::common::helpers::at(replayed, "/run_id"),
        serde_json::json!(expected.ctx.older_id)
    );
    assert_eq!(
        backend.lock().controls,
        usize::from(!expected.ctx.is_queued)
    );
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

fn run_start_gap_case(is_queued: bool) -> crate::support::TestResult {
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
    let ctx = setup_gap_before_restart(&mut engine, &revision, is_queued)?;
    drop(engine);
    // This is the durable boundary after Start reservation but before the
    // enclosing source records the returned run link, not a new run.
    super::super::common::helpers::retain_trigger_start_gap(root.path(), &ctx.source_id, false)?;
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let next = super::super::common::helpers::advance(&profile, "after-start-gap")?;
    verify_gap_after_restart(&mut engine, &backend, &ctx, &next)
}

#[test]
fn persisted_trigger_start_gap_is_superseded_without_late_replay_cancelling_newer()
-> crate::support::TestResult {
    for is_queued in [false, true] {
        run_start_gap_case(is_queued)?;
    }
    Ok(())
}
