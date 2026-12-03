//! Unit tests for Slurm submission, cancellation, cluster status, and job detail DTOs.

use alloc::string::ToString;

#[test]
fn slurm_submit_request_roundtrips_and_defaults_gpus() {
    let valid_hex = "0123456789abcdef".repeat(4);
    let submit: Result<crate::surface::frames::SlurmSubmitRequest, _> =
        serde_json::from_str(&alloc::format!(
            r#"{{
                "partition": "gpu-a100",
                "cpus": 8,
                "memory_mb": 32768,
                "gpus": 2,
                "time_limit_minutes": 60,
                "command": ["nix", "build"],
                "work_id": "{valid_hex}",
                "tenant": "Alice@Onix.dev",
                "job_label": "train-wave-1",
                "expected_rv": 14
            }}"#
        ));
    assert!(submit.is_ok());
    if let Ok(req) = submit {
        assert_eq!(req.partition, "gpu-a100");
        assert_eq!(req.gpus, 2);
        assert_eq!(
            req.work_id
                .as_ref()
                .map(crate::surface::frames::HexIdentity::as_str),
            Some(valid_hex.as_str())
        );
        assert_eq!(
            req.tenant
                .as_ref()
                .map(crate::surface::frames::TenantId::as_str),
            Some("alice@onix.dev")
        );
        assert_eq!(req.expected_rv, Some(14));
        let encoded = super::to_json(&req);
        assert_eq!(
            serde_json::from_str::<crate::surface::frames::SlurmSubmitRequest>(&encoded).ok(),
            Some(req)
        );
    }

    let cpu_only: Result<crate::surface::frames::SlurmSubmitRequest, _> = serde_json::from_str(
        r#"{
            "partition": "cpu",
            "cpus": 4,
            "memory_mb": 4096,
            "time_limit_minutes": 15,
            "command": ["cargo", "test"]
        }"#,
    );
    assert_eq!(cpu_only.ok().map(|req| req.gpus), Some(0));
}

#[test]
fn slurm_submit_and_cancel_reject_invalid_payloads() {
    assert!(
        serde_json::from_str::<crate::surface::frames::SlurmSubmitRequest>(
            r#"{
                "partition": "gpu",
                "cpus": 4,
                "memory_mb": 4096,
                "time_limit_minutes": 15,
                "command": ["echo"],
                "work_id": "not-hex"
            }"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::SlurmSubmitRequest>(
            r#"{
                "partition": "gpu",
                "cpus": 4,
                "memory_mb": 4096,
                "time_limit_minutes": 15,
                "command": ["echo"],
                "tenant": "../escape"
            }"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::SlurmSubmitRequest>(
            r#"{
                "partition": "gpu",
                "cpus": 4,
                "memory_mb": 4096,
                "time_limit_minutes": 15,
                "command": ["echo"],
                "unknown_field": 1
            }"#
        )
        .is_err()
    );

    let empty_cancel: Result<crate::surface::frames::SlurmCancelRequest, _> =
        serde_json::from_str("{}");
    assert_eq!(
        empty_cancel.ok(),
        Some(crate::surface::frames::SlurmCancelRequest { reason: None })
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::SlurmCancelRequest>(r#"{"bogus":true}"#)
            .is_err()
    );
}

#[test]
fn slurm_cluster_status_and_job_detail_roundtrip() {
    let valid_hex = "0123456789abcdef".repeat(4);
    let job = crate::surface::frames::SlurmJobSummaryDto {
        correlation_id: valid_hex,
        external_ref: "slurm-12345".to_string(),
        name: "kiln-train".to_string(),
        partition: "gpu-a100".to_string(),
        state: "RUNNING".to_string(),
        phase: "running".to_string(),
        cpus: 8,
        memory_mb: 32_768,
        gpus: 2,
        tenant: Some("alice@onix.dev".to_string()),
        work_id: None,
        elapsed_secs: Some(120),
        time_limit_minutes: Some(60),
        node_list: Some("gpu01".to_string()),
        exit_code: None,
        reason: None,
    };
    let status = crate::surface::frames::SlurmClusterStatusDto {
        configured: true,
        enabled: true,
        cluster: Some("onix-hpc".to_string()),
        default_partition: Some("gpu-a100".to_string()),
        allowed_partitions: alloc::vec!["gpu-a100".to_string(), "cpu".to_string()],
        active_jobs: 1,
        max_in_flight: 16,
        cached_at_ms: 1_700_000_000_000,
        partitions: alloc::vec![crate::surface::frames::SlurmPartitionDto {
            name: "gpu-a100".to_string(),
            state: "up".to_string(),
            nodes_idle: 3,
            nodes_allocated: 1,
            nodes_total: 4,
            cpus_idle: 96,
            cpus_total: 128,
            gpus_idle: 6,
            gpus_total: 8,
            max_time_minutes: Some(1_440),
        }],
        jobs: alloc::vec![job.clone()],
        error: None,
    };
    let status_json = super::to_json(&status);
    assert_eq!(
        serde_json::from_str::<crate::surface::frames::SlurmClusterStatusDto>(&status_json).ok(),
        Some(status)
    );

    let detail = crate::surface::frames::SlurmJobDetailDto {
        job,
        stdout_tail: Some("step 10/10 ok\n".to_string()),
        stderr_tail: None,
    };
    let detail_json = super::to_json(&detail);
    assert!(!detail_json.contains("\"stderr_tail\""));
    assert_eq!(
        serde_json::from_str::<crate::surface::frames::SlurmJobDetailDto>(&detail_json).ok(),
        Some(detail)
    );
}

#[test]
fn hc_connection_id_normalizes_valid_values() {
    let all = crate::surface::frames::HcConnectionId::all();
    assert_eq!(all.as_str(), crate::surface::frames::HC_CONNECTION_ALL_ID);
    assert!(all.is_all());

    let parsed_all = crate::surface::frames::HcConnectionId::parse("ALL");
    assert_eq!(
        parsed_all
            .as_ref()
            .map(crate::surface::frames::HcConnectionId::as_str),
        Ok("all")
    );
    assert_eq!(
        parsed_all
            .as_ref()
            .map(crate::surface::frames::HcConnectionId::is_all),
        Ok(true)
    );

    let user = crate::surface::frames::HcConnectionId::new("Alice.Dev_01-local");
    assert_eq!(
        user.as_ref()
            .map(crate::surface::frames::HcConnectionId::as_str),
        Ok("alice.dev_01-local")
    );
    assert_eq!(
        user.as_ref()
            .map(crate::surface::frames::HcConnectionId::is_all),
        Ok(false)
    );

    let from_json: Result<crate::surface::frames::HcConnectionId, _> =
        serde_json::from_str(r#""Work.Host-1""#);
    assert_eq!(
        from_json
            .as_ref()
            .map(crate::surface::frames::HcConnectionId::as_str)
            .ok(),
        Some("work.host-1")
    );
    let max_valid = "a".repeat(crate::surface::frames::HcConnectionId::MAX_BYTES);
    assert!(crate::surface::frames::HcConnectionId::parse(&max_valid).is_ok());
}

#[test]
fn hc_connection_id_rejects_invalid_values() {
    let too_long = "a".repeat(crate::surface::frames::HcConnectionId::MAX_BYTES + 1);
    for bad in [
        "",
        "-leading",
        ".leading",
        "_leading",
        "alice..bob",
        "alice/bob",
        "alice\\bob",
        "alice@onix",
        "alice bob",
        "alice\nbob",
        "alice\0bob",
        "alice:1",
        too_long.as_str(),
    ] {
        assert!(
            crate::surface::frames::HcConnectionId::parse(bad).is_err(),
            "expected reject for `{bad:?}`"
        );
        let json = super::to_json(&bad);
        assert!(
            serde_json::from_str::<crate::surface::frames::HcConnectionId>(&json).is_err(),
            "expected serde reject for `{bad:?}`"
        );
    }
}
