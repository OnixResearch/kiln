/// Serialized keys of a single-project queue entry before speculative mode.
const LEGACY_ENTRY_KEYS: [&str; 14] = [
    "id",
    "change",
    "revision",
    "actor",
    "target_ref",
    "source_commit",
    "target_commit",
    "candidate_commit",
    "ci_run",
    "status",
    "detail",
    "created_ms",
    "generation",
    "policy_id",
];

fn assert_serial_storage_shape(database: &std::path::Path) -> super::env::TestResult {
    let connection = rusqlite::Connection::open_with_flags(
        database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let state: Vec<u8> =
        connection.query_row("SELECT document FROM review_state", [], |row| row.get(0))?;
    let mut statement = connection.prepare("SELECT document FROM review_requests")?;
    let journals: Vec<Vec<u8>> = statement
        .query_map([], |row| row.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    let stored: serde_json::Value = serde_json::from_slice(&state)?;
    assert!(stored.get("queue_windows").is_none());
    let expected_keys: std::collections::BTreeSet<&str> = LEGACY_ENTRY_KEYS.into_iter().collect();
    for entry in super::env::field(&stored, "/queue")?
        .as_array()
        .ok_or("queue")?
    {
        let keys: std::collections::BTreeSet<&str> = entry
            .as_object()
            .ok_or("entry")?
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, expected_keys);
    }
    for document in &journals {
        let text_doc = String::from_utf8_lossy(document);
        for key in [
            "\"chain\"",
            "\"superseded_chains\"",
            "\"predecessor\"",
            "build_speculative_integration",
        ] {
            assert!(!text_doc.contains(key), "serial journal gained {key}");
        }
    }
    let build = journals
        .iter()
        .map(|bytes| serde_json::from_slice::<serde_json::Value>(bytes))
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .find(|journal| {
            journal
                .get("request_id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| id.starts_with("queue-build-"))
        })
        .ok_or("queue build journal")?;
    assert_eq!(
        super::env::field(&build, "/response/status")?,
        &serde_json::json!(200)
    );
    assert_eq!(
        super::env::text(&build, "/response/body/operation/kind")?,
        "build_integration"
    );
    Ok(())
}

// r[verify kiln.review.queue.speculative.serial]
// r[verify kiln.review.queue.speculative.serial.scenario.replay]
#[test]
fn serial_queue_records_keep_exactly_the_previous_shape() -> super::env::TestResult {
    let mut h = super::driver::Harness::new(super::env::serial(), 1)?;
    h.enqueue_all()?;
    h.tick()?;
    let candidate = h.candidate(0)?;
    assert_eq!(
        h.parents(&candidate)?,
        (h.fixture.target.clone(), h.source(0)?)
    );
    h.tick()?;
    h.finish(&candidate, true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, candidate);
    let entry = h.queue(0, "")?;
    let keys: std::collections::BTreeSet<&str> = entry
        .as_object()
        .ok_or("entry")?
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        LEGACY_ENTRY_KEYS
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
    );
    assert_serial_storage_shape(&h.fixture.root.path().join("review.sqlite"))
}

// r[verify kiln.review.queue.speculative.profile]
// r[verify kiln.review.queue.speculative.profile.scenario.invalid]
#[test]
fn speculative_profiles_require_bounded_window_and_provider_capability() -> super::env::TestResult {
    let valid = super::env::Fixture::new(super::env::window(1, 3), true)?;
    assert!(kiln_web_service::code_review::Workspace::new(Some(valid.review.clone())).is_ok());
    let explicit_serial = super::env::Fixture::new(
        serde_json::json!({
            "schema": "kiln.review-queue.v1",
            "max_entries": 100,
            "max_candidate_builds": 16,
            "mode": "serial"
        }),
        false,
    )?;
    assert!(
        kiln_web_service::code_review::Workspace::new(Some(explicit_serial.review.clone())).is_ok()
    );
    let without_capability = super::env::Fixture::new(super::env::window(1, 3), false)?;
    assert!(
        kiln_web_service::code_review::Workspace::new(Some(without_capability.review.clone()))
            .is_err()
    );
    let invalid_queues = [
        serde_json::json!({"schema": "kiln.review-queue.v1", "max_entries": 100, "max_candidate_builds": 16, "mode": "speculative"}),
        serde_json::json!({"schema": "kiln.review-queue.v1", "max_entries": 100, "max_candidate_builds": 16, "window": {"floor": 1, "ceiling": 3, "increase": 1, "decrease": 1}}),
        super::env::window(4, 3),
        super::env::window(1, 17),
        serde_json::json!({"schema": "kiln.review-queue.v1", "max_entries": 2, "max_candidate_builds": 16, "mode": "speculative", "window": {"floor": 1, "ceiling": 3, "increase": 1, "decrease": 1}}),
        serde_json::json!({"schema": "kiln.review-queue.v1", "max_entries": 100, "max_candidate_builds": 16, "mode": "speculative", "window": {"floor": 1, "ceiling": 3, "increase": 0, "decrease": 1}}),
    ];
    for queue in invalid_queues {
        let fixture = super::env::Fixture::new(queue.clone(), true)?;
        assert!(
            kiln_web_service::code_review::Workspace::new(Some(fixture.review.clone())).is_err(),
            "admitted {queue}"
        );
    }
    let unknown = serde_json::json!({
        "schema": "kiln.review-queue.v1",
        "max_entries": 100,
        "max_candidate_builds": 16,
        "mode": "speculative",
        "window": {"floor": 1, "ceiling": 3, "increase": 1, "decrease": 1, "batch": true}
    });
    assert!(
        super::env::Fixture::new(unknown, true).is_err(),
        "unknown window field"
    );
    let target = valid.target()?;
    assert_eq!(
        target, valid.target,
        "admission performs no provider effect"
    );
    Ok(())
}

// r[verify kiln.review.queue.speculative.serial]
#[test]
fn advisory_approvals_never_admit_or_qualify_a_speculative_candidate() -> super::env::TestResult {
    let mut h = super::driver::Harness::new(super::env::window(1, 3), 2)?;
    let target = h.fixture.target.clone();
    // Replace the binding approval of the second change with an advisory one.
    super::env::accepted(h.action(
        1,
        super::env::REVIEWER,
        "abstain",
        serde_json::json!({"type": "vote", "value": "abstain"}),
    )?)?;
    super::env::accepted(h.action(
        1,
        super::env::ADVISOR,
        "advise",
        serde_json::json!({"type": "advisory_approve"}),
    )?)?;
    let refused = h.action(
        1,
        super::env::SUBMITTER,
        "enqueue",
        serde_json::json!({"type": "enqueue", "expected_target": target}),
    )?;
    assert_eq!(refused.status, 409);
    assert_eq!(
        super::env::text(
            &serde_json::from_slice::<serde_json::Value>(&refused.body)?,
            "/code"
        )?,
        "review_queue_requirements_unmet"
    );
    // A queued candidate whose binding approval is withdrawn never lands on
    // an advisory approval, even after its exact CI passes.
    super::env::accepted(h.action(
        0,
        super::env::SUBMITTER,
        "enqueue",
        serde_json::json!({"type": "enqueue", "expected_target": target}),
    )?)?;
    h.tick()?;
    let candidate = h.candidate(0)?;
    super::env::accepted(h.action(
        0,
        super::env::REVIEWER,
        "abstain",
        serde_json::json!({"type": "vote", "value": "abstain"}),
    )?)?;
    super::env::accepted(h.action(
        0,
        super::env::ADVISOR,
        "advise",
        serde_json::json!({"type": "advisory_approve"}),
    )?)?;
    h.finish(&candidate, true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, target);
    assert_eq!(h.status(0)?, "blocked");
    assert_eq!(
        super::env::text(&h.detail(0)?, "/queue/detail")?,
        "review_queue_requirements_unmet"
    );
    assert!(super::env::field(&h.detail(0)?, "/change/submission")?.is_null());
    Ok(())
}
