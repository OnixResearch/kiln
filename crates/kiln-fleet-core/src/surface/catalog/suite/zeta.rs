use alloc::string::ToString;

#[test]
fn slurm_cairn_dag_launch_request_roundtrips_and_rejects_invalid() {
    let minimal_req = serde_json::from_str::<crate::wire_types::SlurmCairnDagLaunchRequest>(
        r#"{"repository":"onixresearch/kiln"}"#,
    )
    .ok();
    assert_eq!(
        minimal_req,
        Some(crate::wire_types::SlurmCairnDagLaunchRequest {
            repository: "onixresearch/kiln".to_string(),
            root_change_id: None,
            agent_kind: None,
            partition: None,
            cpus: None,
            memory_mb: None,
            time_limit_minutes: None,
            dry_run: false,
        })
    );
    if let Some(req) = minimal_req {
        let encoded = serde_json::to_string(&req).unwrap_or_default();
        assert!(!encoded.contains("root_change_id"));
        assert!(!encoded.contains("agent_kind"));
        assert!(!encoded.contains("partition"));
        assert!(!encoded.contains("cpus"));
        assert!(!encoded.contains("memory_mb"));
        assert!(!encoded.contains("time_limit_minutes"));
    }

    let full_req = crate::wire_types::SlurmCairnDagLaunchRequest {
        repository: "onixresearch/kiln".to_string(),
        root_change_id: Some("dag-root".to_string()),
        agent_kind: Some("omp".to_string()),
        partition: Some("fleet".to_string()),
        cpus: Some(8),
        memory_mb: Some(16_384),
        time_limit_minutes: Some(90),
        dry_run: true,
    };
    let full_req_json = serde_json::to_string(&full_req).unwrap_or_default();
    assert_eq!(
        serde_json::from_str::<crate::wire_types::SlurmCairnDagLaunchRequest>(&full_req_json).ok(),
        Some(full_req)
    );

    assert!(serde_json::from_str::<crate::wire_types::SlurmCairnDagLaunchRequest>("{}").is_err());
    assert!(
        serde_json::from_str::<crate::wire_types::SlurmCairnDagLaunchRequest>(
            r#"{"repository":"onixresearch/kiln","bogus":true}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::wire_types::SlurmCairnDagLaunchRequest>(
            r#"{"repository":"onixresearch/kiln","cpus":"eight"}"#
        )
        .is_err()
    );
}

#[test]
fn slurm_cairn_dag_node_dto_defaults_and_omits_none() {
    let minimal_node = serde_json::from_str::<crate::wire_types::SlurmCairnDagNodeDto>(
        r#"{"change_id":"node-a","stage":"ready"}"#,
    )
    .ok();
    assert_eq!(
        minimal_node,
        Some(crate::wire_types::SlurmCairnDagNodeDto {
            change_id: "node-a".to_string(),
            stage: "ready".to_string(),
            depends_on: alloc::vec![],
            slurm_job_id: None,
            correlation_id: None,
            dependency_expr: None,
            skipped_reason: None,
        })
    );
    if let Some(node) = minimal_node {
        let encoded = serde_json::to_string(&node).unwrap_or_default();
        assert!(!encoded.contains("slurm_job_id"));
        assert!(!encoded.contains("correlation_id"));
        assert!(!encoded.contains("dependency_expr"));
        assert!(!encoded.contains("skipped_reason"));
    }
    assert!(
        serde_json::from_str::<crate::wire_types::SlurmCairnDagNodeDto>(r#"{"stage":"ready"}"#)
            .is_err()
    );
}

#[test]
fn slurm_cairn_dag_launch_response_roundtrips_and_rejects_invalid() {
    let response = crate::wire_types::SlurmCairnDagLaunchResponse {
        wave_id: "wave-0123456789abcdef".to_string(),
        repository: "onixresearch/kiln".to_string(),
        agent_kind: "omp".to_string(),
        partition: "fleet".to_string(),
        dry_run: false,
        submitted_count: 2,
        skipped_count: 1,
        nodes: alloc::vec![
            crate::wire_types::SlurmCairnDagNodeDto {
                change_id: "node-a".to_string(),
                stage: "ready".to_string(),
                depends_on: alloc::vec![],
                slurm_job_id: Some("101".to_string()),
                correlation_id: Some("0123456789abcdef".repeat(4)),
                dependency_expr: None,
                skipped_reason: None,
            },
            crate::wire_types::SlurmCairnDagNodeDto {
                change_id: "node-b".to_string(),
                stage: "ready".to_string(),
                depends_on: alloc::vec!["node-a".to_string()],
                slurm_job_id: Some("102".to_string()),
                correlation_id: Some("fedcba9876543210".repeat(4)),
                dependency_expr: Some("afterok:101".to_string()),
                skipped_reason: None,
            },
            crate::wire_types::SlurmCairnDagNodeDto {
                change_id: "node-c".to_string(),
                stage: "proposal".to_string(),
                depends_on: alloc::vec!["node-b".to_string()],
                slurm_job_id: None,
                correlation_id: None,
                dependency_expr: None,
                skipped_reason: Some("stage proposal not ready".to_string()),
            },
        ],
    };
    let resp_json = serde_json::to_string(&response).unwrap_or_default();
    assert!(resp_json.contains("\"dependency_expr\":\"afterok:101\""));
    assert!(resp_json.contains("\"skipped_reason\":\"stage proposal not ready\""));
    assert_eq!(
        serde_json::from_str::<crate::wire_types::SlurmCairnDagLaunchResponse>(&resp_json).ok(),
        Some(response)
    );
    assert!(
        serde_json::from_str::<crate::wire_types::SlurmCairnDagLaunchResponse>(
            r#"{"repository":"onixresearch/kiln"}"#
        )
        .is_err()
    );
}
