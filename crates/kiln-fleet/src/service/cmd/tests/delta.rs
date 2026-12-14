//! Unit tests for compute autoscaler plan and apply argument parsers.

#[test]
fn parses_scale_plan_defaults() {
    let planned = super::super::decode::capacity::parse_scale_request(
        &super::args(&[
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
        ]),
        "/v1/compute/scale/plan",
    );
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
    let applied = super::super::decode::capacity::parse_scale_request(
        &scale_apply_override_args(),
        "/v1/compute/scale/apply",
    );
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
        super::super::decode::capacity::parse_scale_request(
            &super::args(&["--pool", "p"]),
            "/v1/compute/scale/plan",
        )
        .is_err()
    );
    assert!(
        super::super::decode::capacity::parse_scale_request(
            &base_scale_args("invalid", "1", "4", &[]),
            "/v1/compute/scale/plan",
        )
        .is_err()
    );
    assert!(
        super::super::decode::capacity::parse_scale_request(
            &base_scale_args("dry_run", "5", "2", &[]),
            "/v1/compute/scale/plan",
        )
        .is_err()
    );
    for (provider, extra) in [
        ("bare_metal_wake", ["--pressure", "1001"]),
        ("dry_run", ["--target-queue", "0"]),
        ("dry_run", ["--max-step", "0"]),
    ] {
        assert!(
            super::super::decode::capacity::parse_scale_request(
                &base_scale_args(provider, "1", "4", &extra),
                "/v1/compute/scale/apply",
            )
            .is_err()
        );
    }
}

// r[verify kiln.aspen_molten.lattice_elastic_autoscale]
// r[verify kiln.aspen_molten.lattice_elastic_autoscale.scenario]
#[test]
fn local_scale_plan_computes_scale_up_drain_budget_cap_and_rejects_invalid_capacity() {
    let scale_up = super::super::decode::local_plan::evaluate_scale_plan_local(&super::args(&[
        "--local",
        "--pool",
        "aspen3-microvm",
        "--provider",
        "micro_vm_pool",
        "--min",
        "1",
        "--max",
        "8",
        "--queue",
        "10",
        "--active",
        "1",
        "--idle",
        "0",
        "--target-queue",
        "2",
        "--max-step",
        "3",
        "--unit-cost-cents",
        "200",
        "--budget-cents",
        "4000",
        "--now-ms",
        "1700000000000",
    ]));
    assert!(matches!(
        scale_up,
        Ok(Ok(
            kiln_fleet_core::autoscaler::AutoscaleDecision::ScaleUp {
                delta: 3,
                current_workers: 1,
                target_workers: 4,
                ..
            }
        ))
    ));

    let drain = super::super::decode::local_plan::evaluate_scale_plan_local(&super::args(&[
        "--local",
        "--pool",
        "aspen1-microvm",
        "--provider",
        "micro_vm_pool",
        "--min",
        "1",
        "--max",
        "8",
        "--queue",
        "0",
        "--active",
        "1",
        "--idle",
        "3",
        "--max-step",
        "2",
        "--now-ms",
        "1700000000000",
    ]));
    assert!(matches!(
        drain,
        Ok(Ok(
            kiln_fleet_core::autoscaler::AutoscaleDecision::ScaleDown {
                delta: 2,
                current_workers: 4,
                target_workers: 2,
                ..
            }
        ))
    ));

    let over_budget = super::super::decode::local_plan::evaluate_scale_plan_local(&super::args(&[
        "--local",
        "--pool",
        "aspen3-microvm",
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
        "--unit-cost-cents",
        "500",
        "--budget-cents",
        "900",
        "--now-ms",
        "1700000000000",
    ]));
    assert!(matches!(
        over_budget,
        Ok(Ok(
            kiln_fleet_core::autoscaler::AutoscaleDecision::BudgetCapped {
                max_affordable_workers: 1,
                ..
            }
        ))
    ));

    let invalid_cap = super::super::decode::local_plan::evaluate_scale_plan_local(&super::args(&[
        "--local",
        "--pool",
        "aspen3-microvm",
        "--provider",
        "micro_vm_pool",
        "--min",
        "9",
        "--max",
        "4",
        "--queue",
        "10",
        "--active",
        "1",
        "--idle",
        "0",
    ]));
    assert!(matches!(
        invalid_cap,
        Ok(Err(diag)) if diag.code == "autoscaler_invalid_spec"
    ));
}

// r[verify kiln.aspen_molten.lattice_elastic_autoscale]
#[test]
fn local_placement_plan_validates_disjoint_multi_host_units_and_rejects_overlap() {
    let valid_json = serde_json::json!({
        "units": [
            {
                "attempt": "a".repeat(64),
                "fence": 101,
                "destination": "aspen3",
                "repository": "OnixResearch/kiln",
                "path": "crates/kiln-ci-core"
            },
            {
                "attempt": "b".repeat(64),
                "fence": 102,
                "destination": "aspen1",
                "repository": "OnixResearch/kiln",
                "path": "crates/kiln-fleet-core"
            }
        ]
    })
    .to_string();
    let ok = super::super::decode::local_plan::evaluate_placement_plan_local(&valid_json);
    assert!(
        ok.is_ok(),
        "expected valid multi-host placement, got {ok:?}"
    );

    let overlap_json = serde_json::json!({
        "units": [
            {
                "attempt": "a".repeat(64),
                "fence": 101,
                "destination": "aspen3",
                "repository": "OnixResearch/kiln",
                "path": "crates/kiln-ci-core"
            },
            {
                "attempt": "b".repeat(64),
                "fence": 102,
                "destination": "aspen1",
                "repository": "OnixResearch/kiln",
                "path": "crates/kiln-ci-core/src"
            }
        ]
    })
    .to_string();
    let err = super::super::decode::local_plan::evaluate_placement_plan_local(&overlap_json);
    assert!(
        err.is_err(),
        "overlapping scopes must be rejected fail-closed"
    );
}
