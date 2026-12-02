use alloc::string::ToString;

#[test]
fn slurm_submit_request_backward_compat_defaults() {
    let legacy_json = r#"{
        "partition": "fleet",
        "cpus": 4,
        "memory_mb": 8192,
        "time_limit_minutes": 30,
        "command": ["omp", "run"]
    }"#;
    let parsed_legacy =
        serde_json::from_str::<crate::wire_types::SlurmSubmitRequest>(legacy_json).ok();
    assert!(parsed_legacy.is_some());
    if let Some(req) = parsed_legacy {
        assert_eq!(req.gpus, 0);
        assert!(req.depends_on_job_ids.is_empty());
        assert_eq!(req.working_dir, None);
        assert_eq!(req.repository, None);
        assert_eq!(req.change_id, None);
        let reencoded = serde_json::to_string(&req).unwrap_or_default();
        assert!(!reencoded.contains("depends_on_job_ids"));
        assert!(!reencoded.contains("working_dir"));
        assert!(!reencoded.contains("repository"));
        assert!(!reencoded.contains("change_id"));
    }
}

#[test]
fn slurm_submit_request_dag_fields_roundtrip_and_negatives() {
    let full = crate::wire_types::SlurmSubmitRequest {
        partition: "fleet".to_string(),
        cpus: 8,
        memory_mb: 16_384,
        gpus: 0,
        time_limit_minutes: 60,
        command: alloc::vec!["claude".to_string(), "--print".to_string()],
        work_id: None,
        tenant: None,
        job_label: Some("cairn-node-b".to_string()),
        expected_rv: Some(9),
        depends_on_job_ids: alloc::vec!["101".to_string(), "102".to_string()],
        working_dir: Some("/home/brittonr/git/OnixResearch/kiln".to_string()),
        repository: Some("onixresearch/kiln".to_string()),
        change_id: Some("wire-cairn-slurm-dag".to_string()),
    };
    let encoded = serde_json::to_string(&full).unwrap_or_default();
    assert!(encoded.contains("\"depends_on_job_ids\":[\"101\",\"102\"]"));
    assert!(encoded.contains("\"working_dir\":\"/home/brittonr/git/OnixResearch/kiln\""));
    assert!(encoded.contains("\"repository\":\"onixresearch/kiln\""));
    assert!(encoded.contains("\"change_id\":\"wire-cairn-slurm-dag\""));
    assert_eq!(
        serde_json::from_str::<crate::wire_types::SlurmSubmitRequest>(&encoded).ok(),
        Some(full)
    );

    assert!(
        serde_json::from_str::<crate::wire_types::SlurmSubmitRequest>(
            r#"{
                "partition": "fleet",
                "cpus": 4,
                "memory_mb": 4096,
                "time_limit_minutes": 15,
                "command": ["omp"],
                "unexpected": true
            }"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::wire_types::SlurmSubmitRequest>(r#"{"partition":"fleet"}"#)
            .is_err()
    );
}

#[test]
fn projects_sync_cairns_request_roundtrips_and_rejects_unknown() {
    let default_req = crate::wire_types::ProjectsSyncCairnsRequest::default();
    let default_json = serde_json::to_string(&default_req).unwrap_or_default();
    assert!(!default_json.contains("\"repository\""));
    assert_eq!(
        serde_json::from_str::<crate::wire_types::ProjectsSyncCairnsRequest>("{}").ok(),
        Some(default_req)
    );

    let scoped_req = crate::wire_types::ProjectsSyncCairnsRequest {
        repository: Some("onixresearch/kiln".to_string()),
        include_incomplete: true,
    };
    let scoped_json = serde_json::to_string(&scoped_req).unwrap_or_default();
    assert!(scoped_json.contains("\"repository\":\"onixresearch/kiln\""));
    assert!(scoped_json.contains("\"include_incomplete\":true"));
    assert_eq!(
        serde_json::from_str::<crate::wire_types::ProjectsSyncCairnsRequest>(&scoped_json).ok(),
        Some(scoped_req)
    );

    assert!(
        serde_json::from_str::<crate::wire_types::ProjectsSyncCairnsRequest>(
            r#"{"repository":"onixresearch/kiln","extra":1}"#
        )
        .is_err()
    );
}

#[test]
fn projects_sync_cairns_summary_and_response_roundtrip() {
    let minimal_summary = serde_json::from_str::<crate::wire_types::CairnAutoImportSummaryDto>(
        r#"{"repository":"onixresearch/kiln"}"#,
    )
    .ok();
    assert_eq!(
        minimal_summary,
        Some(crate::wire_types::CairnAutoImportSummaryDto {
            repository: "onixresearch/kiln".to_string(),
            imported: alloc::vec![],
            skipped: alloc::vec![],
            failed: alloc::vec![],
            total_scanned: 0,
            imported_at_ms: 0,
        })
    );

    let response = crate::wire_types::ProjectsSyncCairnsResponse {
        summaries: alloc::vec![crate::wire_types::CairnAutoImportSummaryDto {
            repository: "onixresearch/kiln".to_string(),
            imported: alloc::vec!["add-dag-a".to_string(), "add-dag-b".to_string()],
            skipped: alloc::vec!["already-imported".to_string()],
            failed: alloc::vec!["broken-spec".to_string()],
            total_scanned: 4,
            imported_at_ms: 1_764_618_200_000,
        }],
        total_imported: 2,
        total_skipped: 1,
        total_failed: 1,
    };
    let resp_json = serde_json::to_string(&response).unwrap_or_default();
    assert_eq!(
        serde_json::from_str::<crate::wire_types::ProjectsSyncCairnsResponse>(&resp_json).ok(),
        Some(response)
    );

    assert!(serde_json::from_str::<crate::wire_types::CairnAutoImportSummaryDto>("{}").is_err());
    assert!(
        serde_json::from_str::<crate::wire_types::ProjectsSyncCairnsResponse>(
            r#"{"summaries":[]}"#
        )
        .is_err()
    );
}
