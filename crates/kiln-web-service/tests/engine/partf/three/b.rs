#[derive(Clone, Copy)]
enum TamperCase {
    Manifest,
    Base,
    Missing,
    Run,
}

impl TamperCase {
    fn label(self) -> &'static str {
        match self {
            Self::Manifest => "manifest",
            Self::Base => "base",
            Self::Missing => "missing",
            Self::Run => "run",
        }
    }
}

fn assert_rejected_manifests(
    engine: &mut kiln_web_service::engine::Engine,
    manifest: &serde_json::Value,
) -> crate::support::TestResult {
    for role in [
        kiln_web_service::engine::Role::Viewer,
        kiln_web_service::engine::Role::Worker,
    ] {
        assert_eq!(
            crate::support::client::call(engine, "POST", "/api/snapshots", manifest.clone(), role)?
                .status,
            403
        );
    }
    let mut unsafe_manifest = manifest.clone();
    *unsafe_manifest
        .pointer_mut("/files/0/path")
        .ok_or_else(|| "fixture file path missing".to_owned())? = serde_json::json!("../escape");
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            "/api/snapshots",
            unsafe_manifest,
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        400
    );
    let mut stale = manifest.clone();
    crate::support::client::set(
        &mut stale,
        "base_revision",
        serde_json::json!("f".repeat(40)),
    )?;
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            "/api/snapshots",
            stale,
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        400
    );
    Ok(())
}

#[test]
fn snapshot_api_rejects_unauthorized_unsafe_and_mismatched_inputs() -> crate::support::TestResult {
    let (_root, profile, base) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend)?;
    crate::support::client::enroll(&mut engine)?;
    let manifest = super::dirty_manifest(&base, b"explicit dirty\n");
    assert_rejected_manifests(&mut engine, &manifest)?;
    let record = crate::support::client::value(&crate::support::client::call(
        &mut engine,
        "POST",
        "/api/snapshots",
        manifest,
        kiln_web_service::engine::Role::Operator,
    )?)?;
    let snapshot_id = super::provenance_str(&record, "manifest_id")?;
    let mismatch = serde_json::json!({
        "project_id": "fixture",
        "request_id": "mismatch",
        "reference": "refs/heads/main",
        "source_revision": "f".repeat(40),
        "snapshot_id": snapshot_id,
    });
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            "/api/runs",
            mismatch,
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        400
    );
    let missing = serde_json::json!({
        "project_id": "fixture",
        "request_id": "missing",
        "source_revision": base,
        "snapshot_id": "f".repeat(64),
    });
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            "/api/runs",
            missing,
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        404
    );
    Ok(())
}

fn read_snapshot_and_run_state(
    database: &rusqlite::Connection,
    run_id: &str,
) -> crate::support::TestResult<(String, Option<String>)> {
    let snapshots_json: String = database
        .query_row(
            "SELECT snapshots_json FROM service_meta WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(crate::support::err)?;
    let dirty_snapshot_json: Option<String> = database
        .query_row(
            "SELECT dirty_snapshot_json FROM runs WHERE run_id=?1",
            [run_id],
            |row| row.get(0),
        )
        .map_err(crate::support::err)?;
    Ok((snapshots_json, dirty_snapshot_json))
}

fn corrupt_stored_snapshot(
    database: &rusqlite::Connection,
    case: TamperCase,
    snapshot_id: &str,
    run_id: &str,
) -> crate::support::TestResult<(String, Option<String>)> {
    let (snapshots_raw, dirty_raw) = read_snapshot_and_run_state(database, run_id)?;
    match case {
        TamperCase::Manifest => {
            let mut snapshots: serde_json::Value =
                serde_json::from_str(&snapshots_raw).map_err(crate::support::err)?;
            *snapshots
                .pointer_mut(&format!("/{snapshot_id}/manifest/files/0/body_base64"))
                .ok_or_else(|| "retained snapshot file missing".to_owned())? =
                serde_json::json!("Y29ycnVwdA==");
            let updated = serde_json::to_string(&snapshots).map_err(crate::support::err)?;
            database
                .execute(
                    "UPDATE service_meta SET snapshots_json=?1 WHERE id=1",
                    [&updated],
                )
                .map_err(crate::support::err)?;
        }
        TamperCase::Base => {
            let mut snapshots: serde_json::Value =
                serde_json::from_str(&snapshots_raw).map_err(crate::support::err)?;
            *snapshots
                .pointer_mut(&format!("/{snapshot_id}/provenance/base_revision"))
                .ok_or_else(|| "retained snapshot base missing".to_owned())? =
                serde_json::json!("f".repeat(40));
            let updated = serde_json::to_string(&snapshots).map_err(crate::support::err)?;
            database
                .execute(
                    "UPDATE service_meta SET snapshots_json=?1 WHERE id=1",
                    [&updated],
                )
                .map_err(crate::support::err)?;
        }
        TamperCase::Missing => {
            database
                .execute("UPDATE service_meta SET snapshots_json='{}' WHERE id=1", [])
                .map_err(crate::support::err)?;
        }
        TamperCase::Run => {
            let dirty_text = dirty_raw.ok_or_else(|| "retained dirty run missing".to_owned())?;
            let mut dirty: serde_json::Value =
                serde_json::from_str(&dirty_text).map_err(crate::support::err)?;
            *dirty
                .pointer_mut("/synthetic_revision")
                .ok_or_else(|| "retained dirty run synthetic_revision missing".to_owned())? =
                serde_json::json!("f".repeat(40));
            let updated = serde_json::to_string(&dirty).map_err(crate::support::err)?;
            database
                .execute(
                    "UPDATE runs SET dirty_snapshot_json=?1 WHERE run_id=?2",
                    rusqlite::params![updated, run_id],
                )
                .map_err(crate::support::err)?;
        }
    }
    read_snapshot_and_run_state(database, run_id)
}

fn verify_tamper_case(case: TamperCase) -> crate::support::TestResult {
    let (_root, profile, base) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let manifest = super::dirty_manifest(&base, b"retained dirty bytes\n");
    let record = crate::support::client::value(&crate::support::client::call(
        &mut engine,
        "POST",
        "/api/snapshots",
        manifest,
        kiln_web_service::engine::Role::Operator,
    )?)?;
    let snapshot_id = super::provenance_str(&record, "manifest_id")?;
    let run = crate::support::client::value(&crate::support::client::call(
        &mut engine,
        "POST",
        "/api/runs",
        serde_json::json!({
            "project_id": "fixture",
            "request_id": "retained-dirty",
            "reference": "refs/heads/main",
            "source_revision": base,
            "snapshot_id": snapshot_id,
        }),
        kiln_web_service::engine::Role::Operator,
    )?)?;
    let run_id = crate::support::client::str_field(&run, "id")?;
    drop(engine);
    let database = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(crate::support::err)?;
    let corrupted = corrupt_stored_snapshot(&database, case, snapshot_id, run_id)?;
    assert!(
        crate::support::env::try_open(profile, backend).is_err(),
        "corrupt snapshot case {} must fail closed",
        case.label()
    );
    let retained = read_snapshot_and_run_state(&database, run_id)?;
    assert_eq!(
        retained, corrupted,
        "recovery must preserve unknown retained data"
    );
    Ok(())
}

#[test]
fn durable_snapshot_tampering_rejects_restart_without_rewriting_retained_state()
-> crate::support::TestResult {
    for case in [
        TamperCase::Manifest,
        TamperCase::Base,
        TamperCase::Missing,
        TamperCase::Run,
    ] {
        verify_tamper_case(case)?;
    }
    Ok(())
}
