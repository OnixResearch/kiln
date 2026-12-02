//! Tests for the opt-in Hetzner Cloud (`hcloud`) compute provisioner.

use std::io::Read;
use std::io::Write;

use super::super::ComputeProvisioner;

fn valid_hcloud_config(base_url: Option<String>) -> super::super::HetznerCloudConfig {
    super::super::HetznerCloudConfig {
        api_token: zeroize::Zeroizing::new("hcloud-test-secret-token-xyz".to_owned()),
        server_type: "cx22".to_owned(),
        image: "ubuntu-24.04".to_owned(),
        location: Some("fsn1".to_owned()),
        name_prefix: "kiln-ci".to_owned(),
        ssh_keys: vec!["ops-key".to_owned()],
        base_url,
        max_workers: 4,
        unit_cost_cents_per_hour: 100,
        max_hourly_budget_cents: 300,
    }
}

fn cloud_spec() -> kiln_fleet_core::autoscaler::AutoscalePoolSpec {
    kiln_fleet_core::autoscaler::AutoscalePoolSpec {
        pool_id: "hetzner-builders".into(),
        provider: kiln_fleet_core::autoscaler::ComputeProviderKind::CloudApi,
        min_workers: 0,
        max_workers: 4,
        target_queue_per_worker: 2,
        scale_up_cooldown_ms: 30_000,
        scale_down_cooldown_ms: 60_000,
        max_scale_step: 4,
        unit_cost_cents_per_hour: 100,
        max_hourly_budget_cents: 300,
    }
}

#[test]
fn hcloud_provisioner_validates_config_budget_and_redacts_token() -> Result<(), String> {
    let mut empty_tok = valid_hcloud_config(None);
    empty_tok.api_token = zeroize::Zeroizing::new("   ".to_owned());
    let tok_err = super::super::HetznerCloudProvisioner::new(empty_tok)
        .err()
        .ok_or_else(|| "expected empty token rejection".to_owned())?;
    assert!(tok_err.contains("hcloud_config"), "{tok_err}");

    let mut bad_type = valid_hcloud_config(None);
    bad_type.server_type = "INVALID_TYPE!".to_owned();
    let type_err = super::super::HetznerCloudProvisioner::new(bad_type)
        .err()
        .ok_or_else(|| "expected invalid server_type rejection".to_owned())?;
    assert!(type_err.contains("server_type"), "{type_err}");

    let mut bad_loc = valid_hcloud_config(None);
    bad_loc.location = Some("-bad".to_owned());
    assert!(super::super::HetznerCloudProvisioner::new(bad_loc).is_err());

    let cfg = valid_hcloud_config(Some("http://127.0.0.1:9".to_owned()));
    let debug_cfg = format!("{cfg:?}");
    assert!(!debug_cfg.contains("hcloud-test-secret-token-xyz"));
    assert!(debug_cfg.contains("<redacted>"));

    let provisioner = super::super::HetznerCloudProvisioner::new(cfg)?;
    let debug_prov = format!("{provisioner:?}");
    assert!(!debug_prov.contains("hcloud-test-secret-token-xyz"));
    assert!(debug_prov.contains("<redacted>"));

    assert_eq!(provisioner.validate_scale_up_budget(1, 2)?, 300);
    let budget_err = provisioner
        .scale_up("hetzner-builders", 4, 1_000)
        .err()
        .ok_or_else(|| "expected budget violation refusal".to_owned())?;
    assert!(
        budget_err.contains("hcloud_budget_exceeded"),
        "{budget_err}"
    );
    Ok(())
}

#[test]
fn hcloud_provisioner_hold_and_budget_cap_are_noops() -> Result<(), String> {
    let hold_provisioner = super::super::HetznerCloudProvisioner::new(valid_hcloud_config(Some(
        "http://127.0.0.1:9".to_owned(),
    )))?;
    let spec = cloud_spec();
    let hold_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 2,
        active_workers: 1,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 200,
        now_ms: 100_000,
        last_scale_ms: None,
    };
    let hold_report = super::super::apply_compute_scale(&spec, &hold_obs, &hold_provisioner)?;
    assert!(!hold_report.applied);
    assert!(matches!(
        hold_report.decision,
        kiln_fleet_core::autoscaler::AutoscaleDecision::Hold { .. }
    ));
    assert!(hold_report.provisioned.is_empty());
    assert!(hold_report.retired.is_empty());

    let capped_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 10,
        active_workers: 3,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 900,
        now_ms: 150_000,
        last_scale_ms: None,
    };
    let capped_report = super::super::apply_compute_scale(&spec, &capped_obs, &hold_provisioner)?;
    assert!(!capped_report.applied);
    assert!(matches!(
        capped_report.decision,
        kiln_fleet_core::autoscaler::AutoscaleDecision::BudgetCapped { .. }
    ));
    Ok(())
}

fn handle_mock_hcloud_request(
    method: &str,
    target: &str,
    next_id: &mut i64,
    srv_state: &std::sync::Mutex<Vec<hcloud::models::Server>>,
) -> Result<(&'static str, String), String> {
    if method == "GET" && target.starts_with("/servers") {
        let list = {
            let guard = srv_state.lock().map_err(|_| "lock poisoned".to_owned())?;
            hcloud::models::ListServersResponse::new(hcloud::models::Meta::default(), guard.clone())
        };
        Ok((
            "200 OK",
            serde_json::to_string(&list).map_err(|e| e.to_string())?,
        ))
    } else if method == "POST" && target == "/servers" {
        *next_id += 1;
        let server = hcloud::models::Server {
            id: *next_id,
            name: format!("kiln-ci-mock-{}", *next_id),
            ..hcloud::models::Server::default()
        };
        srv_state
            .lock()
            .map_err(|_| "lock poisoned".to_owned())?
            .push(server.clone());
        let resp = hcloud::models::CreateServerResponse::new(
            hcloud::models::Action::default(),
            Vec::new(),
            None,
            server,
        );
        Ok((
            "201 Created",
            serde_json::to_string(&resp).map_err(|e| e.to_string())?,
        ))
    } else if method == "DELETE" && target.starts_with("/servers/") {
        let del_id = target
            .trim_start_matches("/servers/")
            .parse::<i64>()
            .map_err(|e| format!("invalid mock server id: {e}"))?;
        srv_state
            .lock()
            .map_err(|_| "lock poisoned".to_owned())?
            .retain(|s| s.id != del_id);
        let resp = hcloud::models::DeleteServerResponse::new();
        Ok((
            "200 OK",
            serde_json::to_string(&resp).map_err(|e| e.to_string())?,
        ))
    } else {
        Ok(("404 Not Found", "{}".to_owned()))
    }
}

#[test]
fn hcloud_provisioner_scales_via_mock_api() -> Result<(), String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let created_servers: std::sync::Arc<std::sync::Mutex<Vec<hcloud::models::Server>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let requests_seen: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));

    let srv_state = std::sync::Arc::clone(&created_servers);
    let srv_reqs = std::sync::Arc::clone(&requests_seen);
    let handle = std::thread::spawn(move || -> Result<(), String> {
        let mut next_id: i64 = 100;
        for _ in 0..5 {
            let (mut stream, _) = listener.accept().map_err(|e| e.to_string())?;
            let mut buf = [0u8; 8_192];
            let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
            let raw = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[]));
            let request_line = raw.lines().next().unwrap_or("").to_owned();
            let parts: Vec<&str> = request_line.split_whitespace().collect();
            let method = parts.first().copied().unwrap_or("");
            let target = parts.get(1).copied().unwrap_or("");
            srv_reqs
                .lock()
                .map_err(|_| "lock poisoned".to_owned())?
                .push(format!("{method} {target}"));
            let (status, body) =
                handle_mock_hcloud_request(method, target, &mut next_id, &srv_state)?;
            let http = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(http.as_bytes())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    });

    let spec = cloud_spec();
    let live_provisioner = super::super::HetznerCloudProvisioner::new(valid_hcloud_config(Some(
        format!("http://{addr}"),
    )))?;
    let up_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 4,
        active_workers: 0,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 400,
        now_ms: 50_000,
        last_scale_ms: None,
    };
    let up_report = super::super::apply_compute_scale(&spec, &up_obs, &live_provisioner)?;
    assert!(up_report.applied);
    assert_eq!(
        up_report.provider,
        kiln_fleet_core::autoscaler::ComputeProviderKind::CloudApi
    );
    assert_eq!(
        up_report.provisioned,
        vec!["kiln-ci-mock-101".to_owned(), "kiln-ci-mock-102".to_owned()]
    );

    let down_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 0,
        active_workers: 1,
        idle_workers: 1,
        draining_workers: 0,
        pressure_permille: 100,
        now_ms: 150_000,
        last_scale_ms: Some(50_000),
    };
    let down_report = super::super::apply_compute_scale(&spec, &down_obs, &live_provisioner)?;
    assert!(down_report.applied);
    assert_eq!(down_report.retired, vec!["kiln-ci-mock-102".to_owned()]);

    handle
        .join()
        .map_err(|_| "mock hcloud thread failed".to_owned())??;
    let recorded = requests_seen
        .lock()
        .map_err(|_| "lock poisoned".to_owned())?;
    assert_eq!(recorded.len(), 5);
    Ok(())
}
