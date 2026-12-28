mod snapshots_and_retries;
mod speculative_and_vcs;
mod watchdog_and_canary;
mod work_bridge;

pub(super) use super::{
    AutonomousRolloutState, MAX_ADMITTED_SPECULATIVE_TICKETS, MAX_RETAINED_ROLLOUT_EVALUATIONS,
    ROLLOUT_TRANSITION_RING_CAPACITY, RolloutTickInput, RolloutTransitionKind,
    SpeculativeAdmissionMode, SpeculativeWorkAdmissionBridge, SpeculativeWorkTicket,
};
pub(super) use crate::orchestrate::runner::cycle::Dispatcher;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) struct TestFleet {
    _dir: tempfile::TempDir,
    pub(super) service: std::sync::Arc<crate::api::Service>,
    pub(super) dispatcher: Dispatcher,
}

pub(super) fn spawn_multi_arch_dispatcher() -> TestResult<TestFleet> {
    let dir = tempfile::tempdir()?;
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixcomputer/onix-core".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    std::fs::write(
        dir.path().join("enrollment.json"),
        serde_json::to_vec(&enrollment)?,
    )?;
    let ep_aspen1 = "1111111111111111111111111111111111111111111111111111111111111111";
    let ep_aspen2 = "2222222222222222222222222222222222222222222222222222222222222222";
    let ep_mac_pro = "3333333333333333333333333333333333333333333333333333333333333333";
    let cfg_json = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:0"],
        "peers": {
            "aspen1.tail.ts.net": "aspen1",
            "aspen2.tail.ts.net": "aspen2",
            "britton-mac-pro.tail.ts.net": "britton-mac-pro"
        },
        "iroh_peers": {
            ep_aspen1: "aspen1",
            ep_aspen2: "aspen2",
            ep_mac_pro: "britton-mac-pro"
        },
        "operators": ["britton-desktop"],
        "tailscale": "/run/current-system/sw/bin/tailscale",
        "implementer": {
            "database": dir.path().join("implementer.sqlite"),
            "enrollment": dir.path().join("enrollment.json"),
        },
        "inventory": dir.path().join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": "britton-desktop",
    });
    let parsed = crate::config::FleetConfig::from_json(&serde_json::to_vec(&cfg_json)?)?;
    let service = std::sync::Arc::new(crate::api::Service::new(parsed)?);
    let mut dispatcher = Dispatcher::new(std::sync::Arc::clone(&service))?;
    dispatcher.set_pressure_sampling_enabled(false);
    Ok(TestFleet {
        _dir: dir,
        service,
        dispatcher,
    })
}

pub(super) fn route_operator_post(
    service: &crate::api::Service,
    path: &str,
    body: &serde_json::Value,
    now_ms: u64,
) -> TestResult<serde_json::Value> {
    let principal = super::coordinator_principal(&service.config.machine);
    let req = crate::http::Request::new(
        "POST".to_owned(),
        path.to_owned(),
        None,
        serde_json::to_vec(body)?,
    );
    let resp = service.route_with_principal(&principal, &req, now_ms);
    if !(200..300).contains(&resp.status) {
        return Err(format!("{path} failed ({}): {}", resp.status, resp.body).into());
    }
    Ok(resp.body)
}

pub(super) fn report_healthy_host(
    service: &crate::api::Service,
    machine: &str,
    rev: &str,
    generation: u64,
    now_ms: u64,
) -> TestResult {
    let payload = serde_json::json!({
        "observed_rev": rev,
        "observed_generation": generation,
        "system_path": format!("/nix/store/00000000000000000000000000000000-nixos-system-{machine}"),
        "conditions": [
            {
                "kind": "ready",
                "status": "true",
                "observed_generation": generation,
                "reason": "systemd ready",
                "updated_ms": now_ms
            },
            {
                "kind": "smoke_passed",
                "status": "true",
                "observed_generation": generation,
                "reason": "onix-watchdog green",
                "updated_ms": now_ms
            }
        ]
    });
    let _ = route_operator_post(
        service,
        &format!("/v1/machines/{machine}/status"),
        &payload,
        now_ms,
    )?;
    Ok(())
}

pub(super) fn three_wave_plan(fence_epoch: u64) -> kiln_fleet_core::canary_rollout::RolloutPlan {
    let gates = kiln_fleet_core::canary_rollout::HealthGate::standard_fleet_gates();
    kiln_fleet_core::canary_rollout::RolloutPlan {
        rollout_id: "rollout-wave31-loop".to_owned(),
        commit_sha: kiln_fleet_core::GitRevision::parse("rev-wave31-001")
            .unwrap_or_else(|err| unreachable!("{err}")),
        fence_epoch,
        waves: vec![
            kiln_fleet_core::canary_rollout::RolloutWave {
                name: "wave0-canary-aspen2".to_owned(),
                hosts: vec![kiln_fleet_core::canary_rollout::RolloutHostTarget {
                    host: "aspen2".to_owned(),
                    previous_generation: "/nix/var/nix/profiles/system-41-link".to_owned(),
                }],
                required_health_gates: gates.clone(),
                watchdog_timeout_ms: 60_000,
            },
            kiln_fleet_core::canary_rollout::RolloutWave {
                name: "wave1-aspen1".to_owned(),
                hosts: vec![kiln_fleet_core::canary_rollout::RolloutHostTarget {
                    host: "aspen1".to_owned(),
                    previous_generation: "/nix/var/nix/profiles/system-52-link".to_owned(),
                }],
                required_health_gates: gates.clone(),
                watchdog_timeout_ms: 60_000,
            },
            kiln_fleet_core::canary_rollout::RolloutWave {
                name: "wave2-britton-mac-pro".to_owned(),
                hosts: vec![kiln_fleet_core::canary_rollout::RolloutHostTarget {
                    host: "britton-mac-pro".to_owned(),
                    previous_generation: "/nix/var/nix/profiles/system-18-link".to_owned(),
                }],
                required_health_gates: gates,
                watchdog_timeout_ms: 90_000,
            },
        ],
    }
}

pub(super) fn route_operator_get(
    service: &crate::api::Service,
    path: &str,
    now_ms: u64,
) -> TestResult<serde_json::Value> {
    let principal = super::coordinator_principal(&service.config.machine);
    let req = crate::http::Request::new("GET".to_owned(), path.to_owned(), None, Vec::new());
    let resp = service.route_with_principal(&principal, &req, now_ms);
    if !(200..300).contains(&resp.status) {
        return Err(format!("GET {path} failed ({}): {}", resp.status, resp.body).into());
    }
    Ok(resp.body)
}
