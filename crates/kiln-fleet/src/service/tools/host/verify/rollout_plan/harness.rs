//! Shared loopback fleet, payload builders, and MCP JSON-RPC harness helpers.

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) struct LoopbackFleet {
    pub(super) _dir: tempfile::TempDir,
    pub(super) service: std::sync::Arc<crate::api::Service>,
    pub(super) url: String,
}

pub(super) fn spawn_loopback_fleet_with(
    repos: &[&str],
    multi_host: bool,
) -> TestResult<LoopbackFleet> {
    let dir = tempfile::tempdir()?;
    let enrollment = kiln_impl_core::Enrollment {
        repositories: repos.iter().map(|repo| (*repo).to_owned()).collect(),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    std::fs::write(
        dir.path().join("enrollment.json"),
        serde_json::to_vec(&enrollment)?,
    )?;
    let mut cfg_json = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:0"],
        "peers": {},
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
    if multi_host && let Some(obj) = cfg_json.as_object_mut() {
        let ep_aspen1 = "1111111111111111111111111111111111111111111111111111111111111111";
        let ep_aspen2 = "2222222222222222222222222222222222222222222222222222222222222222";
        let ep_mac_pro = "3333333333333333333333333333333333333333333333333333333333333333";
        obj.insert(
            "peers".to_owned(),
            serde_json::json!({
                "aspen1.tail.ts.net": "aspen1",
                "aspen2.tail.ts.net": "aspen2",
                "britton-mac-pro.tail.ts.net": "britton-mac-pro"
            }),
        );
        obj.insert(
            "iroh_peers".to_owned(),
            serde_json::json!({
                ep_aspen1: "aspen1",
                ep_aspen2: "aspen2",
                ep_mac_pro: "britton-mac-pro"
            }),
        );
    }
    let parsed = crate::config::FleetConfig::from_json(&serde_json::to_vec(&cfg_json)?)?;
    let service = std::sync::Arc::new(crate::api::Service::new(parsed)?);
    let listeners = crate::server::bind(&["127.0.0.1:0".parse()?])?;
    let address = listeners
        .first()
        .ok_or("missing loopback listener")?
        .local_addr()?;
    let _threads = crate::server::spawn(listeners, &service)?;
    Ok(LoopbackFleet {
        _dir: dir,
        service,
        url: format!("http://{address}"),
    })
}

pub(super) fn spawn_loopback_fleet() -> TestResult<LoopbackFleet> {
    spawn_loopback_fleet_with(&["onix/kiln"], false)
}

pub(super) fn speculative_payload(cached_closures: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "commit": {
            "repo": "onixcomputer/onix-core",
            "change_id": "kvwllrqv",
            "commit_sha": "deadbeef0123456789",
            "affected_hosts": [
                {
                    "host": "britton-mac-pro",
                    "target_arch": "aarch64-linux",
                    "priority": 50
                },
                {
                    "host": "aspen2",
                    "target_arch": "x86_64-linux",
                    "priority": 100
                },
                {
                    "host": "aspen1",
                    "target_arch": "x86_64-linux",
                    "priority": 80,
                    "cas_publish_target": "iroh-cas://aspen-override"
                }
            ]
        },
        "builders": [
            {
                "machine": "aspen1",
                "arch": "x86_64-linux",
                "healthy": true,
                "paused": false,
                "active_slots": 1,
                "max_slots": 4,
                "iroh_endpoint_id": "iroh-aspen1"
            },
            {
                "machine": "aspen2",
                "arch": "x86_64-linux",
                "healthy": true,
                "paused": false,
                "active_slots": 0,
                "max_slots": 4,
                "iroh_endpoint_id": "iroh-aspen2"
            },
            {
                "machine": "britton-mac-pro",
                "arch": "aarch64-linux",
                "healthy": true,
                "paused": false,
                "active_slots": 0,
                "max_slots": 2,
                "iroh_endpoint_id": "iroh-mac-pro"
            }
        ],
        "cached_closures": cached_closures
    })
}

pub(super) fn three_wave_canary_plan(fence_epoch: u64) -> serde_json::Value {
    let gates = serde_json::json!([
        "tailscale",
        "onix_creds_agent",
        "aspen_vault",
        "onix_watchdog"
    ]);
    serde_json::json!({
        "rollout_id": "rollout-wave28-fleet",
        "commit_sha": "deadbeef0123456789",
        "fence_epoch": fence_epoch,
        "waves": [
            {
                "name": "wave0-canary-aspen2",
                "hosts": [
                    {
                        "host": "aspen2",
                        "previous_generation": "/nix/var/nix/profiles/system-41-link"
                    }
                ],
                "required_health_gates": gates,
                "watchdog_timeout_ms": 60_000
            },
            {
                "name": "wave1-aspen1",
                "hosts": [
                    {
                        "host": "aspen1",
                        "previous_generation": "/nix/var/nix/profiles/system-52-link"
                    }
                ],
                "required_health_gates": gates,
                "watchdog_timeout_ms": 60_000
            },
            {
                "name": "wave2-britton-mac-pro",
                "hosts": [
                    {
                        "host": "britton-mac-pro",
                        "previous_generation": "/nix/var/nix/profiles/system-18-link"
                    }
                ],
                "required_health_gates": gates,
                "watchdog_timeout_ms": 90_000
            }
        ]
    })
}

pub(super) fn wave_success_events(
    fence: u64,
    wave_idx: usize,
    host: &str,
) -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({
            "host_deploy_succeeded": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "tailscale",
                "healthy": true
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "onix_creds_agent",
                "healthy": true
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "aspen_vault",
                "healthy": true
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "onix_watchdog",
                "healthy": true
            }
        }),
        serde_json::json!({
            "advance_wave": {
                "event_fence": fence
            }
        }),
    ]
}

pub(super) fn happy_canary_events(fence: u64) -> Vec<serde_json::Value> {
    let mut events = vec![
        serde_json::json!({ "start": { "event_fence": fence } }),
        serde_json::json!({ "fence_acquired": { "event_fence": fence } }),
    ];
    events.extend(wave_success_events(fence, 0, "aspen2"));
    events.extend(wave_success_events(fence, 1, "aspen1"));
    events.extend(wave_success_events(fence, 2, "britton-mac-pro"));
    events
}

pub(super) fn canary_fail_events(fence: u64) -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({ "start": { "event_fence": fence } }),
        serde_json::json!({ "fence_acquired": { "event_fence": fence } }),
        serde_json::json!({
            "host_deploy_succeeded": {
                "event_fence": fence,
                "wave_idx": 0,
                "host": "aspen2"
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": 0,
                "host": "aspen2",
                "gate": "aspen_vault",
                "healthy": false
            }
        }),
    ]
}

pub(super) fn mcp_rpc(
    server: &mut super::McpServer,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> TestResult<serde_json::Value> {
    let line = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
    .to_string();
    let reply = server
        .handle_line(&line)
        .ok_or_else(|| format!("missing MCP reply for {method}"))?;
    Ok(serde_json::from_str(&reply)?)
}

pub(super) fn spawn_multi_host_loopback_fleet() -> TestResult<LoopbackFleet> {
    spawn_loopback_fleet_with(&["onix/kiln"], true)
}

pub(super) fn report_healthy_machine_status(
    client: &crate::client::ApiClient,
    machine: &str,
    rev: &str,
    generation: u64,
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
                "updated_ms": crate::log::now_ms()
            },
            {
                "kind": "smoke_passed",
                "status": "true",
                "observed_generation": generation,
                "reason": "onix-watchdog green",
                "updated_ms": crate::log::now_ms()
            }
        ]
    });
    let (status, body) = client.request(
        "POST",
        &format!("/v1/machines/{machine}/status"),
        Some(&payload),
    )?;
    assert_eq!(status, 200, "failed to report status for {machine}: {body}");
    Ok(())
}

pub(super) fn spawn_e2e_loopback_fleet() -> TestResult<LoopbackFleet> {
    spawn_loopback_fleet_with(&["onix/kiln", "onixcomputer/onix-core"], true)
}
