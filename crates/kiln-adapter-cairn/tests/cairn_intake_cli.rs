use kiln_adapter_cairn::implementation::CairnImplementationPolicy;
use kiln_impl_core::{AcceptanceObligation, Enrollment, TerminalPolicy, WorkBudget};
use kiln_types::ContentId;
use kiln_implementer::Implementer;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn write(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap_or_else(|_| unreachable!());
}

#[test]
fn intake_binary_admits_one_cairn_unit_and_deduplicates_replay() {
    let directory = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let database = directory.path().join("work.sqlite");
    let enrollment_file = directory.path().join("enrollment.json");
    let policy_file = directory.path().join("policy.json");
    let snapshot_file = directory.path().join("snapshot.json");
    let digest = "a".repeat(64);
    let enrollment = Enrollment {
        repositories: BTreeSet::from(["onix/cairn".to_string()]),
        actors: BTreeSet::from(["operator".to_string()]),
    };
    write(
        &enrollment_file,
        &serde_json::to_vec(&enrollment).unwrap_or_else(|_| unreachable!()),
    );
    let policy = CairnImplementationPolicy {
        repository: "onix/cairn".to_string(),
        project: "cairn".to_string(),
        base: None,
        actor: "operator".to_string(),
        requested_outcome: "implement".to_string(),
        acceptance: vec![AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        permitted_paths: vec!["crates/cairn-cli".to_string()],
        permitted_effects: BTreeSet::from(["write_source".to_string()]),
        verification_profile: ContentId::from_blake3_hex("b".repeat(64))
            .unwrap_or_else(|_| unreachable!()),
        budget: WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority: 1,
    };
    write(
        &policy_file,
        &serde_json::to_vec(&policy).unwrap_or_else(|_| unreachable!()),
    );
    let snapshot = json!({
        "schema": "cairn.implementation-ready.v1",
        "outcome": "ready",
        "complete": true,
        "selection": [{
            "change": "demo",
            "unit": "task:build",
            "requirement_references": ["demo.behavior"],
            "snapshot_digest": digest,
            "archive_ready": false
        }],
        "changes": [{
            "name": "demo",
            "path": ".cairn/changes/demo",
            "archive_ready": false,
            "implementation_ready": true,
            "completion_only": false,
            "blockers": [],
            "units": [{"unit": "task:build", "requirement_references": ["demo.behavior"]}],
            "gates": {
                "proposal": {"valid": true},
                "design": {"valid": true},
                "tasks": {"valid": true}
            },
            "snapshot_digest": digest
        }]
    });
    write(
        &snapshot_file,
        &serde_json::to_vec(&snapshot).unwrap_or_else(|_| unreachable!()),
    );

    for (sequence, expected) in [
        (
            7,
            "{\"outcome\":\"ready\",\"selected\":1,\"admitted\":1,\"duplicate\":0,\"superseded\":0,\"retired\":0}",
        ),
        (
            8,
            "{\"outcome\":\"ready\",\"selected\":1,\"admitted\":0,\"duplicate\":1,\"superseded\":0,\"retired\":0}",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_kiln-cairn-intake"))
            .arg("--database")
            .arg(&database)
            .arg("--enrollment")
            .arg(&enrollment_file)
            .arg("--snapshot")
            .arg(&snapshot_file)
            .arg("--policy")
            .arg(&policy_file)
            .arg("--sequence")
            .arg(sequence.to_string())
            .output()
            .unwrap_or_else(|_| unreachable!());
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
    }
    let mut implementer =
        Implementer::open(&database, enrollment.clone()).unwrap_or_else(|_| unreachable!());
    let work_ledger = implementer.work().unwrap_or_else(|_| unreachable!());
    assert_eq!(work_ledger.current().count(), 1);
    assert!(work_ledger.superseded().is_empty());
    drop(implementer);

    // Genuinely changed snapshot digest at a higher sequence supersedes cleanly.
    let changed_digest = "c".repeat(64);
    let changed_snapshot = json!({
        "schema": "cairn.implementation-ready.v1",
        "outcome": "ready",
        "complete": true,
        "selection": [{
            "change": "demo",
            "unit": "task:build",
            "requirement_references": ["demo.behavior"],
            "snapshot_digest": changed_digest,
            "archive_ready": false
        }],
        "changes": [{
            "name": "demo",
            "path": ".cairn/changes/demo",
            "archive_ready": false,
            "implementation_ready": true,
            "completion_only": false,
            "blockers": [],
            "units": [{"unit": "task:build", "requirement_references": ["demo.behavior"]}],
            "gates": {
                "proposal": {"valid": true},
                "design": {"valid": true},
                "tasks": {"valid": true}
            },
            "snapshot_digest": changed_digest
        }]
    });
    write(
        &snapshot_file,
        &serde_json::to_vec(&changed_snapshot).unwrap_or_else(|_| unreachable!()),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_kiln-cairn-intake"))
        .arg("--database")
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--snapshot")
        .arg(&snapshot_file)
        .arg("--policy")
        .arg(&policy_file)
        .arg("--sequence")
        .arg("9")
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "{\"outcome\":\"ready\",\"selected\":1,\"admitted\":0,\"duplicate\":0,\"superseded\":1,\"retired\":0}"
    );
    let mut implementer =
        Implementer::open(&database, enrollment.clone()).unwrap_or_else(|_| unreachable!());
    let work_ledger = implementer.work().unwrap_or_else(|_| unreachable!());
    assert_eq!(work_ledger.current().count(), 1);
    assert_eq!(work_ledger.superseded().len(), 1);
    drop(implementer);

    // Complete empty snapshot retires the stale cairn_task item.
    let empty_snapshot = json!({
        "schema": "cairn.implementation-ready.v1",
        "outcome": "empty",
        "complete": true,
        "selection": [],
        "changes": []
    });
    write(
        &snapshot_file,
        &serde_json::to_vec(&empty_snapshot).unwrap_or_else(|_| unreachable!()),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_kiln-cairn-intake"))
        .arg("--database")
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--snapshot")
        .arg(&snapshot_file)
        .arg("--policy")
        .arg(&policy_file)
        .arg("--sequence")
        .arg("10")
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "{\"outcome\":\"empty\",\"selected\":0,\"admitted\":0,\"duplicate\":0,\"superseded\":0,\"retired\":1}"
    );
    let mut implementer =
        Implementer::open(&database, enrollment).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        implementer
            .work()
            .unwrap_or_else(|_| unreachable!())
            .current()
            .count(),
        0
    );
}

#[test]
fn intake_binary_compact_mode_compacts_and_rejects_mixed_flags() {
    let directory = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let database = directory.path().join("work.sqlite");
    let enrollment_file = directory.path().join("enrollment.json");
    let enrollment = Enrollment {
        repositories: BTreeSet::from(["onix/cairn".to_string()]),
        actors: BTreeSet::from(["operator".to_string()]),
    };
    write(
        &enrollment_file,
        &serde_json::to_vec(&enrollment).unwrap_or_else(|_| unreachable!()),
    );
    let implementer = Implementer::open(&database, enrollment).unwrap_or_else(|_| unreachable!());
    drop(implementer);

    let output = Command::new(env!("CARGO_BIN_EXE_kiln-cairn-intake"))
        .arg("--compact")
        .arg("--database")
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "{\"mode\":\"compact\",\"before_superseded\":0,\"after_superseded\":0,\"removed\":0,\"vacuumed\":true}"
    );

    let invalid = Command::new(env!("CARGO_BIN_EXE_kiln-cairn-intake"))
        .arg("--compact")
        .arg("--database")
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--sequence")
        .arg("1")
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(!invalid.status.success());
}

#[test]
fn intake_binary_reports_auto_compacted_count_only_when_nonzero() {
    let directory = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let database = directory.path().join("work.sqlite");
    let enrollment_file = directory.path().join("enrollment.json");
    let policy_file = directory.path().join("policy.json");
    let snapshot_file = directory.path().join("snapshot.json");
    let digest = "a".repeat(64);
    let enrollment = Enrollment {
        repositories: BTreeSet::from(["onix/cairn".to_string()]),
        actors: BTreeSet::from(["operator".to_string()]),
    };
    write(
        &enrollment_file,
        &serde_json::to_vec(&enrollment).unwrap_or_else(|_| unreachable!()),
    );
    let policy = CairnImplementationPolicy {
        repository: "onix/cairn".to_string(),
        project: "cairn".to_string(),
        base: None,
        actor: "operator".to_string(),
        requested_outcome: "implement".to_string(),
        acceptance: vec![AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        permitted_paths: vec!["crates/cairn-cli".to_string()],
        permitted_effects: BTreeSet::from(["write_source".to_string()]),
        verification_profile: ContentId::from_blake3_hex("b".repeat(64))
            .unwrap_or_else(|_| unreachable!()),
        budget: WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority: 1,
    };
    write(
        &policy_file,
        &serde_json::to_vec(&policy).unwrap_or_else(|_| unreachable!()),
    );
    let snapshot = json!({
        "schema": "cairn.implementation-ready.v1",
        "outcome": "ready",
        "complete": true,
        "selection": [{
            "change": "demo",
            "unit": "task:build",
            "requirement_references": ["demo.behavior"],
            "snapshot_digest": digest,
            "archive_ready": false
        }],
        "changes": [{
            "name": "demo",
            "path": ".cairn/changes/demo",
            "archive_ready": false,
            "implementation_ready": true,
            "completion_only": false,
            "blockers": [],
            "units": [{"unit": "task:build", "requirement_references": ["demo.behavior"]}],
            "gates": {
                "proposal": {"valid": true},
                "design": {"valid": true},
                "tasks": {"valid": true}
            },
            "snapshot_digest": digest
        }]
    });
    write(
        &snapshot_file,
        &serde_json::to_vec(&snapshot).unwrap_or_else(|_| unreachable!()),
    );

    // First intake admits 1 work item and omits `"compacted"`.
    let first = Command::new(env!("CARGO_BIN_EXE_kiln-cairn-intake"))
        .arg("--database")
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--snapshot")
        .arg(&snapshot_file)
        .arg("--policy")
        .arg(&policy_file)
        .arg("--sequence")
        .arg("1")
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(first.status.success());
    assert_eq!(
        String::from_utf8_lossy(&first.stdout).trim(),
        "{\"outcome\":\"ready\",\"selected\":1,\"admitted\":1,\"duplicate\":0,\"superseded\":0,\"retired\":0}"
    );

    // Build > AUTO_COMPACT_SUPERSEDED_THRESHOLD redundant superseded entries via pure Implementer::admit
    // by alternating between two work versions (no external sqlite/python tools needed).
    let target_superseded = kiln_implementer::AUTO_COMPACT_SUPERSEDED_THRESHOLD + 5;
    {
        let mut implementer =
            Implementer::open(&database, enrollment.clone()).unwrap_or_else(|_| unreachable!());
        let base_work = implementer
            .work()
            .unwrap_or_else(|_| unreachable!())
            .current()
            .next()
            .cloned()
            .unwrap_or_else(|| unreachable!());
        let mut alt_work = base_work.clone();
        alt_work
            .aliases
            .first_mut()
            .unwrap_or_else(|| unreachable!())
            .version = ContentId::from_blake3_hex("c".repeat(64)).unwrap_or_else(|_| unreachable!());
        for step in 1..=target_superseded {
            let mut next = if step % 2 == 1 {
                alt_work.clone()
            } else {
                base_work.clone()
            };
            next.revision = u64::try_from(step + 1).unwrap_or_else(|_| unreachable!());
            implementer
                .admit(&next, None)
                .unwrap_or_else(|_| unreachable!());
        }
        // End on base_work (`digest = "a"*64`) so the next intake of `snapshot_file` is a pure Duplicate.
        let mut final_work = base_work;
        final_work.revision =
            u64::try_from(target_superseded + 2).unwrap_or_else(|_| unreachable!());
        implementer
            .admit(&final_work, None)
            .unwrap_or_else(|_| unreachable!());
        let superseded_len = implementer
            .work()
            .unwrap_or_else(|_| unreachable!())
            .superseded()
            .len();
        assert!(superseded_len > kiln_implementer::AUTO_COMPACT_SUPERSEDED_THRESHOLD);
    }

    // Re-running intake on identical snapshot auto-compacts redundant superseded copies
    // (retaining 1 distinct unreferenced historical version `alt_work`) and prints `"compacted"`.
    let expected_removed = if target_superseded % 2 == 1 {
        // target_superseded + 1 total superseded entries (extra final_work superseded alt_work)
        target_superseded
    } else {
        target_superseded - 1
    };
    let next_sequence = target_superseded + 10;
    let compacted = Command::new(env!("CARGO_BIN_EXE_kiln-cairn-intake"))
        .arg("--database")
        .arg(&database)
        .arg("--enrollment")
        .arg(&enrollment_file)
        .arg("--snapshot")
        .arg(&snapshot_file)
        .arg("--policy")
        .arg(&policy_file)
        .arg("--sequence")
        .arg(next_sequence.to_string())
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        compacted.status.success(),
        "{}",
        String::from_utf8_lossy(&compacted.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&compacted.stdout).trim(),
        format!(
            "{{\"outcome\":\"ready\",\"selected\":1,\"admitted\":0,\"duplicate\":1,\"superseded\":0,\"retired\":0,\"compacted\":{expected_removed}}}"
        )
    );
}
