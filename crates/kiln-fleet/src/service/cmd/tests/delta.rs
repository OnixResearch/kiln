//! Unit tests for compute autoscaler plan and apply argument parsers.

#[test]
fn parses_scale_plan_defaults() {
    let planned = super::super::decode::capacity::parse_scale_plan(&super::args(&[
        "--pool",
        "microvm-ci",
        "--provider",
        "micro_vm_pool",
        "--min",
        "1",
        "--max",
        "8",
        "--queue",
        "12",
        "--active",
        "2",
        "--idle",
        "0",
    ]));
    assert_eq!(
        planned,
        Ok(super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: "/v1/compute/scale/plan".to_owned(),
            body: Some(serde_json::json!({
                "spec": {
                    "pool_id": "microvm-ci",
                    "provider": "micro_vm_pool",
                    "min_workers": 1,
                    "max_workers": 8,
                    "target_queue_per_worker": 1,
                    "scale_up_cooldown_ms": 60_000,
                    "scale_down_cooldown_ms": 300_000,
                    "max_scale_step": 4,
                    "unit_cost_cents_per_hour": 0,
                    "max_hourly_budget_cents": 0,
                },
                "observation": {
                    "queue_depth": 12,
                    "active_workers": 2,
                    "idle_workers": 0,
                    "draining_workers": 0,
                    "pressure_permille": 0,
                },
            })),
        })
    );
}

fn scale_apply_override_args() -> Vec<String> {
    super::args(&[
        "--pool",
        "cloud-burst",
        "--provider",
        "cloud_api",
        "--min",
        "0",
        "--max",
        "16",
        "--queue",
        "20",
        "--active",
        "4",
        "--idle",
        "1",
        "--draining",
        "2",
        "--pressure",
        "900",
        "--target-queue",
        "2",
        "--max-step",
        "3",
        "--up-cooldown-ms",
        "30000",
        "--down-cooldown-ms",
        "120000",
        "--unit-cost-cents",
        "250",
        "--budget-cents",
        "5000",
        "--last-scale-ms",
        "1000000",
        "--server",
        "http://127.0.0.1:8095",
    ])
}

#[test]
fn parses_scale_apply_with_overrides() {
    let applied = super::super::decode::capacity::parse_scale_apply(&scale_apply_override_args());
    assert_eq!(
        applied,
        Ok(super::super::args::ParsedRequest {
            server: Some("http://127.0.0.1:8095".to_owned()),
            method: "POST",
            path: "/v1/compute/scale/apply".to_owned(),
            body: Some(serde_json::json!({
                "spec": {
                    "pool_id": "cloud-burst",
                    "provider": "cloud_api",
                    "min_workers": 0,
                    "max_workers": 16,
                    "target_queue_per_worker": 2,
                    "scale_up_cooldown_ms": 30_000,
                    "scale_down_cooldown_ms": 120_000,
                    "max_scale_step": 3,
                    "unit_cost_cents_per_hour": 250,
                    "max_hourly_budget_cents": 5_000,
                },
                "observation": {
                    "queue_depth": 20,
                    "active_workers": 4,
                    "idle_workers": 1,
                    "draining_workers": 2,
                    "pressure_permille": 900,
                    "last_scale_ms": 1_000_000,
                },
            })),
        })
    );
}

fn base_scale_args(provider: &str, min: &str, max: &str, extra: &[&str]) -> Vec<String> {
    let mut values = super::args(&[
        "--pool",
        "p",
        "--provider",
        provider,
        "--min",
        min,
        "--max",
        max,
        "--queue",
        "1",
        "--active",
        "1",
        "--idle",
        "0",
    ]);
    values.extend(super::args(extra));
    values
}

#[test]
fn rejects_invalid_scale_inputs() {
    assert!(
        super::super::decode::capacity::parse_scale_plan(&super::args(&["--pool", "p"])).is_err()
    );
    assert!(
        super::super::decode::capacity::parse_scale_plan(&base_scale_args(
            "invalid",
            "1",
            "4",
            &[],
        ))
        .is_err()
    );
    assert!(
        super::super::decode::capacity::parse_scale_plan(&base_scale_args(
            "dry_run",
            "5",
            "2",
            &[],
        ))
        .is_err()
    );
    for (provider, extra) in [
        ("bare_metal_wake", ["--pressure", "1001"]),
        ("dry_run", ["--target-queue", "0"]),
        ("dry_run", ["--max-step", "0"]),
    ] {
        assert!(
            super::super::decode::capacity::parse_scale_apply(&base_scale_args(
                provider, "1", "4", &extra,
            ))
            .is_err()
        );
    }
}
