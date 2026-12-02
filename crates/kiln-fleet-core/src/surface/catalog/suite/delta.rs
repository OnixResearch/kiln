use alloc::string::ToString;

const LEGACY_MERGE_TRAIN_JSON: &str = r#"{
    "schema_version": 1,
    "repository": "onixresearch/kiln",
    "target_branch": "dev",
    "target_base_sha": "abc123",
    "paused": false,
    "paused_by": null,
    "paused_reason": null,
    "paused_at_ms": null,
    "active_batch": null,
    "bisect": null,
    "queue": [
        {
            "position": 1,
            "entry": {
                "pr_number": 42,
                "repository": "onixresearch/kiln",
                "target_branch": "dev",
                "head_sha": "def456",
                "change_id": null,
                "author": "alice",
                "reviewed": true,
                "last_green_ms": 1000,
                "enqueued_at_ms": 1050
            }
        }
    ],
    "metrics": {
        "enqueued_total": 3,
        "landed_total": 2,
        "auto_dequeued_sync_total": 0,
        "mechanical_autofix_total": 1,
        "logic_kickback_total": 0,
        "batch_ci_runs_total": 2,
        "bisect_ejected_total": 0,
        "interacting_pair_ejected_total": 0,
        "target_drift_invalidations_total": 0,
        "total_wait_ms": 5000,
        "conflict_iterations_total": 1
    }
}"#;

#[test]
fn merge_train_status_dto_legacy_compat() {
    let parsed_legacy =
        serde_json::from_str::<crate::wire_types::MergeTrainStatusDto>(LEGACY_MERGE_TRAIN_JSON)
            .ok();
    assert!(parsed_legacy.is_some());
    if let Some(status) = parsed_legacy {
        assert_eq!(status.schema_version, 1);
        assert_eq!(status.policy, None);
        assert_eq!(status.next_batch_preview, None);
        assert!(status.recent_events.is_empty());
        assert_eq!(status.metrics.conflict_aware_reorders_total, 0);
        assert_eq!(status.queue.len(), 1);
        if let Some(first) = status.queue.first() {
            assert_eq!(first.entry.pr_number, 42);
            assert!(first.entry.touched_paths.is_empty());
            assert_eq!(first.entry.fifo_skips, 0);
        }
    }
}

fn sample_rich_policy() -> crate::wire_types::MergeTrainPolicySummaryDto {
    crate::wire_types::MergeTrainPolicySummaryDto {
        grouping_mode: "conflict_aware".to_string(),
        max_batch_size: 5,
        batch_wait_ms: 1_800_000,
        green_window_ms: 28_800_000,
        max_conflict_iterations: 3,
        max_fifo_skips: 3,
        allowlist_rules_count: 3,
        allowlist_rules: alloc::vec![
            crate::wire_types::MergeTrainAllowlistRuleDto {
                matcher: crate::wire_types::MergeTrainPathMatchRuleDto::Exact(
                    "Cargo.lock".to_string()
                ),
                regenerator_id: "cargo-lock".to_string(),
            },
            crate::wire_types::MergeTrainAllowlistRuleDto {
                matcher: crate::wire_types::MergeTrainPathMatchRuleDto::GlobSuffix(
                    "*.lock".to_string()
                ),
                regenerator_id: "lockfile-regen".to_string(),
            },
            crate::wire_types::MergeTrainAllowlistRuleDto {
                matcher: crate::wire_types::MergeTrainPathMatchRuleDto::Prefix(
                    "generated/".to_string()
                ),
                regenerator_id: "codegen".to_string(),
            },
        ],
    }
}

fn sample_rich_status() -> crate::wire_types::MergeTrainStatusDto {
    crate::wire_types::MergeTrainStatusDto {
        schema_version: 1,
        repository: Some("onixresearch/kiln".to_string()),
        target_branch: "dev".to_string(),
        target_base_sha: Some("0123456789abcdef".to_string()),
        paused: false,
        paused_by: None,
        paused_reason: None,
        paused_at_ms: None,
        active_batch: None,
        bisect: None,
        queue: alloc::vec![crate::wire_types::MergeTrainQueuedEntryDto {
            position: 1,
            entry: crate::wire_types::MergeTrainEntryDto {
                pr_number: 101,
                repository: "onixresearch/kiln".to_string(),
                target_branch: "dev".to_string(),
                head_sha: "head101".to_string(),
                change_id: Some("chg-101".to_string()),
                author: "alice".to_string(),
                reviewed: true,
                last_green_ms: 10_000,
                enqueued_at_ms: 10_500,
                touched_paths: alloc::vec![
                    "Cargo.lock".to_string(),
                    "crates/foo/src/lib.rs".to_string(),
                ],
                fifo_skips: 2,
            },
        }],
        metrics: crate::wire_types::MergeTrainMetricsDto {
            enqueued_total: 10,
            landed_total: 8,
            conflict_aware_reorders_total: 4,
            ..crate::wire_types::MergeTrainMetricsDto::default()
        },
        policy: Some(sample_rich_policy()),
        next_batch_preview: Some(sample_rich_preview()),
        recent_events: sample_rich_events(),
    }
}

fn sample_rich_preview() -> crate::wire_types::MergeTrainNextBatchPreviewDto {
    crate::wire_types::MergeTrainNextBatchPreviewDto {
        planned_prs: alloc::vec![101, 103],
        skipped_prs: alloc::vec![crate::wire_types::MergeTrainSkippedPrPreviewDto {
            pr_number: 102,
            overlapping_paths: alloc::vec!["crates/foo/src/lib.rs".to_string()],
            overlapping_prs: alloc::vec![101],
            fifo_skips: 3,
            is_barrier: true,
        }],
        barrier_pr: Some(102),
        wait_remaining_ms: 45_000,
        flush_ready: false,
    }
}

fn sample_rich_events() -> alloc::vec::Vec<crate::wire_types::MergeTrainEventDto> {
    alloc::vec![crate::wire_types::MergeTrainEventDto {
        schema_version: 1,
        kind: "logic_conflict_kickback".to_string(),
        repository: "onixresearch/kiln".to_string(),
        target_branch: "dev".to_string(),
        timestamp_ms: 20_000,
        batch_id: Some("mtb-0123456789abcdef".to_string()),
        pr_numbers: alloc::vec![101, 102],
        landed_sha: None,
        base_sha: Some("0123456789abcdef".to_string()),
        conflicts: alloc::vec![crate::wire_types::MergeTrainConflictLocationDto {
            path: "crates/foo/src/lib.rs".to_string(),
            line: Some(88),
        }],
        actor: Some("kiln-fleet".to_string()),
        details: Some("non-mechanical conflict".to_string()),
    }]
}

#[test]
fn merge_train_status_dto_rich_roundtrip_and_negatives() {
    let rich = sample_rich_status();
    let rich_json = serde_json::to_string(&rich).unwrap_or_default();
    assert!(rich_json.contains(r#""kind":"exact","pattern":"Cargo.lock""#));
    assert!(rich_json.contains(r#""kind":"glob_suffix","pattern":"*.lock""#));
    assert!(rich_json.contains(r#""kind":"prefix","pattern":"generated/""#));
    assert!(rich_json.contains(r#""grouping_mode":"conflict_aware""#));
    assert!(rich_json.contains(r#""conflict_aware_reorders_total":4"#));
    assert_eq!(
        serde_json::from_str::<crate::wire_types::MergeTrainStatusDto>(&rich_json).ok(),
        Some(rich)
    );

    assert!(
        serde_json::from_str::<crate::wire_types::MergeTrainAllowlistRuleDto>(
            r#"{"matcher":{"kind":"regex","pattern":".*"},"regenerator_id":"r"}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::wire_types::MergeTrainSkippedPrPreviewDto>(
            r#"{"fifo_skips":1}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::wire_types::MergeTrainEventDto>(r#"{"schema_version":1}"#)
            .is_err()
    );
}
