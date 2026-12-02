fn sample_profile() -> super::WorkerStatusProfile {
    super::WorkerStatusProfile {
        schema: "kiln.worker-status.v1".into(),
        maximum_ttl_ms: 3000,
        maximum_clock_skew_ms: 10,
        workers: vec![super::spec::WorkerAdmission {
            worker_id: "w".into(),
            principal: "worker".into(),
            project_id: "p".into(),
            target_id: "a".repeat(64),
            maximum_slots: 2,
        }],
    }
}

fn sample_heartbeat() -> super::spec::Heartbeat {
    super::spec::Heartbeat {
        schema: "kiln.worker-heartbeat.v1".into(),
        worker_id: "w".into(),
        project_id: "p".into(),
        target_id: "a".repeat(64),
        session_id: "b".repeat(64),
        session_started_at_ms: 1000,
        sequence: 0,
        sent_at_ms: 1000,
        ttl_ms: 3000,
        observed_slots: 2,
        active_slots: 1,
    }
}

fn assert_observed(
    path: &std::path::Path,
    profile: super::WorkerStatusProfile,
    target_id: &str,
    now_ms: u64,
    expected: (bool, usize, usize),
) -> Result<(), String> {
    let store = super::Store::open(path, profile)?;
    let observed = store
        .observe_target(target_id, now_ms)?
        .ok_or("retained worker observation missing")?;
    assert_eq!(observed.is_online, expected.0);
    assert_eq!(
        (observed.observed_slots, observed.active_slots),
        (expected.1, expected.2)
    );
    Ok(())
}

#[test]
fn admitted_duplicate_does_not_renew_expiry_and_replay_cannot_resurrect() -> Result<(), String> {
    let p = sample_profile();
    let h = sample_heartbeat();
    let worker = p.workers.first().ok_or("one admitted worker")?;
    assert_eq!(
        super::spec::admit_heartbeat(&p, worker, &h, None, 1000),
        Ok(true)
    );
    let retained = super::spec::Retained {
        heartbeat: h.clone(),
        received_at_ms: 1000,
        principal: worker.principal.clone(),
    };
    assert_eq!(
        super::spec::admit_heartbeat(&p, worker, &h, Some(&retained), 2000),
        Ok(false)
    );
    assert!(!retained.is_online(4000));
    assert!(super::spec::admit_heartbeat(&p, worker, &h, Some(&retained), 4000).is_err());
    Ok(())
}

#[test]
fn future_wrong_target_regressing_sequence_and_live_session_replacement_denied()
-> Result<(), String> {
    let p = sample_profile();
    let h = sample_heartbeat();
    let worker = p.workers.first().ok_or("one admitted worker")?;
    let retained = super::spec::Retained {
        heartbeat: h.clone(),
        received_at_ms: 1000,
        principal: worker.principal.clone(),
    };
    let mut changed = h.clone();
    changed.sent_at_ms = 1011;
    assert!(super::spec::admit_heartbeat(&p, worker, &changed, None, 1000).is_err());
    changed = h.clone();
    changed.target_id = "c".repeat(64);
    assert!(super::spec::admit_heartbeat(&p, worker, &changed, None, 1000).is_err());
    changed = h.clone();
    changed.sequence = 0;
    changed.sent_at_ms = 1100;
    assert!(super::spec::admit_heartbeat(&p, worker, &changed, Some(&retained), 1100).is_err());
    changed = h;
    changed.session_id = "c".repeat(64);
    changed.session_started_at_ms = 1100;
    changed.sent_at_ms = 1100;
    assert!(super::spec::admit_heartbeat(&p, worker, &changed, Some(&retained), 1100).is_err());
    changed.session_started_at_ms = 4001;
    changed.sent_at_ms = 4001;
    assert_eq!(
        super::spec::admit_heartbeat(&p, worker, &changed, Some(&retained), 4001),
        Ok(true)
    );
    Ok(())
}

#[test]
fn retained_liveness_respects_current_principal_and_shorter_ttl_after_restart() -> Result<(), String>
{
    let root = tempfile::tempdir().map_err(|e| format!("private temporary directory: {e:?}"))?;
    let path = root.path().join("workers.sqlite");
    let p = sample_profile();
    let worker = p.workers.first().ok_or("one admitted worker")?;
    let store = super::Store::open(&path, p.clone())?;
    let retained = super::spec::Retained {
        heartbeat: sample_heartbeat(),
        received_at_ms: 1000,
        principal: worker.principal.clone(),
    };
    let payload = serde_json::to_vec(&retained).map_err(|e| format!("retained heartbeat: {e}"))?;
    store
        .connection
        .execute(
            "INSERT INTO worker_status VALUES(?1,?2)",
            rusqlite::params![retained.heartbeat.worker_id, payload],
        )
        .map_err(|e| format!("insert retained heartbeat: {e:?}"))?;
    let observed = store
        .observe_target(&worker.target_id, 1100)?
        .ok_or("retained worker observation")?;
    assert!(observed.is_online);
    assert_eq!((observed.observed_slots, observed.active_slots), (2, 1));
    drop(store);
    let mut shorter = p.clone();
    shorter.maximum_ttl_ms = 300;
    assert_observed(&path, shorter, &worker.target_id, 2000, (false, 0, 0))?;
    let mut rotated = p.clone();
    rotated
        .workers
        .first_mut()
        .ok_or("one admitted worker")?
        .principal = "new:worker".into();
    assert_observed(&path, rotated, &worker.target_id, 1100, (false, 0, 0))?;
    Ok(())
}

#[test]
fn lost_observations_allow_sequence_gaps_but_not_regression_or_changed_replay() -> Result<(), String>
{
    let p = sample_profile();
    let worker = p.workers.first().ok_or("one admitted worker")?;
    let retained = super::spec::Retained {
        heartbeat: sample_heartbeat(),
        received_at_ms: 1000,
        principal: worker.principal.clone(),
    };
    let mut resumed = sample_heartbeat();
    resumed.sequence = 5;
    resumed.sent_at_ms = 5000;
    assert_eq!(
        super::spec::admit_heartbeat(&p, worker, &resumed, Some(&retained), 5000),
        Ok(true)
    );
    // A daemon may have started while the controller was unavailable. Its
    // first delivered observation is fresh even if its session is older.
    assert_eq!(
        super::spec::admit_heartbeat(&p, worker, &resumed, None, 5000),
        Ok(true)
    );
    let latest = super::spec::Retained {
        heartbeat: resumed.clone(),
        received_at_ms: 5000,
        principal: worker.principal.clone(),
    };
    resumed.sequence = 4;
    resumed.sent_at_ms = 5100;
    assert!(super::spec::admit_heartbeat(&p, worker, &resumed, Some(&latest), 5100).is_err());
    resumed.sequence = 5;
    assert!(super::spec::admit_heartbeat(&p, worker, &resumed, Some(&latest), 5100).is_err());
    Ok(())
}

#[test]
fn compatible_workers_share_a_target_but_cannot_share_worker_identity() -> Result<(), String> {
    let mut p = sample_profile();
    let mut second = p.workers.first().ok_or("one admitted worker")?.clone();
    second.worker_id = "second".into();
    p.workers.push(second);
    assert!(p.admit().is_ok());
    let first_id = p
        .workers
        .first()
        .ok_or("one admitted worker")?
        .worker_id
        .clone();
    p.workers
        .last_mut()
        .ok_or("second admitted worker")?
        .worker_id = first_id;
    assert!(p.admit().is_err());
    Ok(())
}
