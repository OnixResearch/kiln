//! Retained automation authority vs runtime-owned schedule settings.
//!
//! Flipping a registration's `enabled` flag (or its declared interval/due time)
//! in the policy file must never refuse boot: those are mutable settings. Every
//! immutable authority field must still fail closed.

const FAR_FUTURE_MS: u64 = 4_102_444_800_000;
const AUTHORITY_ERROR: &str = "differs from retained authority";

type Engine = kiln_web_service::engine::Engine;
type Policy = kiln_web_service::automation::AutomationProfile;

struct Rig {
    root: tempfile::TempDir,
    profile: kiln_web_service::profile::ServiceProfile,
    revision: String,
    backend: std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
}

impl Rig {
    fn new() -> crate::support::TestResult<Self> {
        let (root, profile, revision) = crate::support::env::fixture()?;
        Ok(Self {
            root,
            profile,
            revision,
            backend: super::common::ops::new_backend(),
        })
    }

    fn policy(&self) -> crate::support::TestResult<Policy> {
        super::common::helpers::policy(self.root.path())
    }

    fn open(&self) -> crate::support::TestResult<Engine> {
        crate::support::env::open(self.profile.clone(), self.backend.clone())
    }

    /// First boot: enroll the project, admit the policy and start one run.
    fn first_boot(&self, policy: &Policy) -> crate::support::TestResult<String> {
        let mut engine = self.open()?;
        crate::support::client::enroll(&mut engine)?;
        engine
            .configure_automation(policy.clone())
            .map_err(crate::support::err)?;
        let response = super::common::ops::trigger_push(
            &mut engine,
            "00000000-0000-4000-8000-0000000000a1",
            &self.revision,
        )?;
        assert_eq!(response.status, 202);
        super::common::helpers::run_id(&response)
    }

    fn reopen(&self, policy: &Policy) -> crate::support::TestResult<Result<Engine, String>> {
        let mut engine = self.open()?;
        Ok(engine.configure_automation(policy.clone()).map(|()| engine))
    }

    fn database(&self) -> crate::support::TestResult<rusqlite::Connection> {
        rusqlite::Connection::open(self.root.path().join("state/service.sqlite"))
            .map_err(crate::support::err)
    }

    fn audit(&self, method: &str) -> crate::support::TestResult<Vec<(String, String)>> {
        let connection = self.database()?;
        let mut statement = connection
            .prepare("SELECT target, decision FROM audit_events WHERE method=?1 ORDER BY ordinal")
            .map_err(crate::support::err)?;
        let rows = statement
            .query_map([method], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(crate::support::err)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(crate::support::err)
    }

    fn stored_identity(&self) -> crate::support::TestResult<String> {
        self.database()?
            .query_row(
                "SELECT automation_policy_identity FROM service_meta WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(crate::support::err)
    }

    fn overwrite_identity(&self, identity: &str) -> crate::support::TestResult {
        self.database()?
            .execute(
                "UPDATE service_meta SET automation_policy_identity=?1 WHERE id=1",
                [identity],
            )
            .map_err(crate::support::err)?;
        Ok(())
    }

    fn migrate(&self, policy: &Policy, is_confirmed: bool) -> crate::support::TestResult<Result<String, String>> {
        let service = self.root.path().join("service.json");
        let automation = self.root.path().join("automation.json");
        std::fs::write(&service, serde_json::to_vec_pretty(&self.profile).map_err(crate::support::err)?)
            .map_err(crate::support::err)?;
        std::fs::write(&automation, serde_json::to_vec_pretty(policy).map_err(crate::support::err)?)
            .map_err(crate::support::err)?;
        let mut arguments = vec![
            "--profile".to_owned(),
            service.display().to_string(),
            "--automation".to_owned(),
            automation.display().to_string(),
        ];
        if is_confirmed {
            arguments.push("--confirm".to_owned());
        }
        Ok(kiln_web_service::developer::automation_migrate_cli_args(&arguments))
    }
}

fn schedule(
    engine: &mut Engine,
) -> crate::support::TestResult<serde_json::Value> {
    let status = super::common::ops::get_automation(engine)?;
    status
        .pointer("/schedules/0")
        .cloned()
        .ok_or_else(|| "schedule view missing".to_owned())
}

fn set_schedule(policy: &mut Policy, is_enabled: bool, next_due_ms: Option<u64>) -> crate::support::TestResult {
    let schedule = policy
        .schedules
        .first_mut()
        .ok_or_else(|| "schedule missing".to_owned())?;
    schedule.enabled = is_enabled;
    schedule.next_due_ms = next_due_ms;
    Ok(())
}

#[test]
fn toggling_a_schedule_in_the_policy_file_reopens_cleanly_and_preserves_runs() -> crate::support::TestResult {
    let rig = Rig::new()?;
    let disabled = rig.policy()?;
    let run_id = rig.first_boot(&disabled)?;
    let identity_before = rig.stored_identity()?;

    let mut enabled = disabled.clone();
    set_schedule(&mut enabled, true, Some(FAR_FUTURE_MS))?;
    let mut engine = rig
        .reopen(&enabled)?
        .map_err(|error| format!("enabling a schedule must not refuse boot: {error}"))?;
    let view = schedule(&mut engine)?;
    assert_eq!(super::common::helpers::at(&view, "/enabled"), serde_json::json!(true));
    assert_eq!(
        super::common::helpers::at(&view, "/next_due_ms"),
        serde_json::json!(FAR_FUTURE_MS)
    );
    let run = super::common::ops::get_run(&mut engine, &run_id)?;
    assert_eq!(
        super::common::helpers::at(&run, "/source_revision"),
        serde_json::json!(rig.revision)
    );
    drop(engine);
    assert_eq!(
        rig.audit("BOOT")?,
        [(
            "/automation/schedule/periodic".to_owned(),
            format!("reconciled enabled=true interval_ms=Some(60000) next_due_ms=Some({FAR_FUTURE_MS})")
        )]
    );
    // The authority digest is unchanged by a mutable-setting change.
    let identity_after = rig.stored_identity()?;
    let authority = |identity: &str| {
        serde_json::from_str::<serde_json::Value>(identity.trim_start_matches("kiln.automation-authority.v2:"))
            .ok()
            .and_then(|value| value.get("authority").cloned())
    };
    assert!(authority(&identity_before).is_some());
    assert_eq!(authority(&identity_before), authority(&identity_after));

    // Reopening with the same file again is a no-op: nothing new is audited.
    drop(rig.reopen(&enabled)?.map_err(crate::support::err)?);
    assert_eq!(rig.audit("BOOT")?.len(), 1);

    // And back: disabling is reconciled the same way.
    let mut engine = rig
        .reopen(&disabled)?
        .map_err(|error| format!("disabling a schedule must not refuse boot: {error}"))?;
    let view = schedule(&mut engine)?;
    assert_eq!(super::common::helpers::at(&view, "/enabled"), serde_json::json!(false));
    drop(engine);
    assert_eq!(rig.audit("BOOT")?.len(), 2);
    Ok(())
}

#[test]
fn a_runtime_toggle_survives_reopen_when_the_policy_file_did_not_change() -> crate::support::TestResult {
    let rig = Rig::new()?;
    let policy = rig.policy()?;
    rig.first_boot(&policy)?;
    let mut engine = rig.reopen(&policy)?.map_err(crate::support::err)?;
    let due_ms = kiln_web_service::host::wall_ms().saturating_add(3_600_000);
    let response = crate::support::client::call(
        &mut engine,
        "POST",
        "/api/automation",
        serde_json::json!({
            "request_id": "enable-periodic",
            "kind": "schedule",
            "id": "periodic",
            "enabled": true,
            "next_due_ms": due_ms
        }),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(response.status, 200, "{}", String::from_utf8_lossy(&response.body));
    drop(engine);

    let mut engine = rig.reopen(&policy)?.map_err(crate::support::err)?;
    let view = schedule(&mut engine)?;
    assert_eq!(super::common::helpers::at(&view, "/enabled"), serde_json::json!(true));
    assert!(rig.audit("BOOT")?.is_empty());
    Ok(())
}

#[test]
fn tampering_with_any_immutable_policy_field_still_fails_closed() -> crate::support::TestResult {
    type Mutation = (&'static str, fn(&mut Policy));
    let mutations: [Mutation; 7] = [
        ("max_records", |policy| policy.max_records += 1),
        ("max_tick_effects", |policy| policy.max_tick_effects = 1),
        ("status_limit", |policy| policy.status_limit += 1),
        ("schedule max_interval_ms", |policy| {
            if let Some(schedule) = policy.schedules.first_mut() {
                schedule.max_interval_ms += 1;
            }
        }),
        ("schedule min_interval_ms", |policy| {
            if let Some(schedule) = policy.schedules.first_mut() {
                schedule.min_interval_ms += 1;
            }
        }),
        ("trigger push ceiling", |policy| {
            if let Some(trigger) = policy.triggers.first_mut() {
                trigger.push = false;
            }
        }),
        ("trigger supersession", |policy| {
            if let Some(trigger) = policy.triggers.first_mut() {
                trigger.supersede_queued = true;
            }
        }),
    ];
    for (name, mutate) in mutations {
        let rig = Rig::new()?;
        let policy = rig.policy()?;
        rig.first_boot(&policy)?;
        let mut tampered = policy.clone();
        mutate(&mut tampered);
        let error = rig
            .reopen(&tampered)?
            .err()
            .ok_or_else(|| format!("{name}: an immutable change must refuse boot"))?;
        assert!(error.contains(AUTHORITY_ERROR), "{name}: {error}");
        assert!(error.contains("automation-migrate --confirm"), "{name}: {error}");
        // The refusal left the retained state intact.
        drop(rig.reopen(&policy)?.map_err(|error| format!("{name}: {error}"))?);
    }
    Ok(())
}

#[test]
fn adding_a_registration_is_a_structural_change_that_fails_closed() -> crate::support::TestResult {
    let rig = Rig::new()?;
    let policy = rig.policy()?;
    rig.first_boot(&policy)?;
    let mut widened = policy.clone();
    let mut extra = widened
        .schedules
        .first()
        .cloned()
        .ok_or_else(|| "schedule missing".to_owned())?;
    extra.id = "nightly".into();
    widened.schedules.push(extra);
    let error = rig
        .reopen(&widened)?
        .err()
        .ok_or_else(|| "a new registration must refuse boot".to_owned())?;
    assert!(error.contains(AUTHORITY_ERROR), "{error}");
    Ok(())
}

#[test]
fn a_database_pinned_by_the_legacy_whole_profile_identity_still_opens_when_unchanged() -> crate::support::TestResult {
    let rig = Rig::new()?;
    let policy = rig.policy()?;
    rig.first_boot(&policy)?;
    let legacy = kiln_review_service::support::identity(&policy).map_err(crate::support::err)?;
    rig.overwrite_identity(legacy.as_str())?;
    drop(rig.reopen(&policy)?.map_err(crate::support::err)?);
    assert!(rig.stored_identity()?.starts_with("kiln.automation-authority.v2:"));
    assert_eq!(rig.audit("BOOT")?.len(), 1);
    Ok(())
}

#[test]
fn the_live_failure_is_recoverable_only_through_the_confirmed_migration_command() -> crate::support::TestResult {
    let rig = Rig::new()?;
    let policy = rig.policy()?;
    let run_id = rig.first_boot(&policy)?;
    // A database written before the split pinned the whole-profile digest, so
    // flipping `enabled` afterwards changes the identity it was checked against.
    let legacy = kiln_review_service::support::identity(&policy).map_err(crate::support::err)?;
    rig.overwrite_identity(legacy.as_str())?;
    let mut flipped = policy.clone();
    set_schedule(&mut flipped, true, Some(FAR_FUTURE_MS))?;
    let error = rig
        .reopen(&flipped)?
        .err()
        .ok_or_else(|| "a legacy identity cannot prove an edited profile unchanged".to_owned())?;
    assert!(error.contains(AUTHORITY_ERROR), "{error}");

    // The command refuses without --confirm and leaves the database untouched.
    let refusal = rig
        .migrate(&flipped, false)?
        .err()
        .ok_or_else(|| "migration without --confirm must be refused".to_owned())?;
    assert!(refusal.contains("--confirm"), "{refusal}");
    assert_eq!(rig.stored_identity()?, legacy.as_str());

    let report = rig.migrate(&flipped, true)?.map_err(crate::support::err)?;
    assert!(report.contains("schedule:periodic"), "{report}");
    assert_eq!(rig.audit("MIGRATE")?.len(), 1);

    let mut engine = rig
        .reopen(&flipped)?
        .map_err(|error| format!("the migrated policy must boot: {error}"))?;
    let view = schedule(&mut engine)?;
    assert_eq!(super::common::helpers::at(&view, "/enabled"), serde_json::json!(true));
    let run = super::common::ops::get_run(&mut engine, &run_id)?;
    assert_eq!(
        super::common::helpers::at(&run, "/source_revision"),
        serde_json::json!(rig.revision)
    );
    Ok(())
}

#[test]
fn a_confirmed_migration_applies_a_structural_authority_change() -> crate::support::TestResult {
    let rig = Rig::new()?;
    let policy = rig.policy()?;
    rig.first_boot(&policy)?;
    let mut changed = policy.clone();
    changed.max_records += 50;
    assert!(rig.reopen(&changed)?.is_err());
    rig.migrate(&changed, true)?.map_err(crate::support::err)?;
    drop(rig.reopen(&changed)?.map_err(crate::support::err)?);
    // The previous authority is now the one that is refused.
    assert!(rig.reopen(&policy)?.is_err());
    Ok(())
}

/// The worker daemon discovers work with `project_id` alone; paging or search
/// parameters and the unscoped list stay worker-forbidden.
#[test]
fn a_worker_discovers_its_projects_active_runs_but_cannot_page_or_search() -> crate::support::TestResult {
    let rig = Rig::new()?;
    let mut engine = rig.open()?;
    crate::support::client::enroll(&mut engine)?;
    let started =
        crate::support::client::value(&crate::support::client::start(&mut engine, "start")?)?;
    let run_id = crate::support::client::str_field(&started, "id")?;
    let listed = crate::support::client::get(
        &mut engine,
        "/api/runs?project_id=fixture",
        kiln_web_service::engine::Role::Worker,
    )?;
    assert_eq!(listed.status, 200);
    let body = crate::support::client::value(&listed)?;
    let row = body
        .get("runs")
        .and_then(serde_json::Value::as_array)
        .and_then(|runs| runs.iter().find(|row| row.get("id") == Some(&serde_json::json!(run_id))))
        .ok_or_else(|| "the active run must be discoverable".to_owned())?;
    assert_eq!(
        super::common::helpers::at(row, "/source_revision"),
        serde_json::json!(rig.revision)
    );
    assert!(!super::common::helpers::at(row, "/execution").is_null());
    assert!(!super::common::helpers::at(row, "/attempt_id").is_null());
    for denied in [
        "/api/runs",
        "/api/runs?project_id=fixture&limit=1",
        "/api/runs?project_id=fixture&q=fixture",
        "/api/runs?project_id=fixture&outcome=success",
    ] {
        let response = crate::support::client::get(
            &mut engine,
            denied,
            kiln_web_service::engine::Role::Worker,
        )?;
        assert_eq!(response.status, 403, "{denied}");
    }
    Ok(())
}
