use std::os::unix::fs::PermissionsExt as _;

pub const COORDINATOR: &str = "britton-desktop";
pub const PEER: &str = "aspen3";
const PEER_NODE: &str = "aspen3-1.bison-tailor.ts.net.";
const REPOSITORY: &str = "onix/kiln";
const ACTOR: &str = "operator";

const TAILSCALE: &str = r#"#!/bin/sh
echo "no such peer" >&2
exit 1
"#;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

static FAKE_TAILSCALE: std::sync::OnceLock<Result<std::path::PathBuf, String>> =
    std::sync::OnceLock::new();

fn executable(name: &str, script: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("kiln-fleet-{name}-{}", std::process::id()));
    if !path.exists() {
        let staging = path.with_extension(format!("{:?}.tmp", std::thread::current().id()));
        std::fs::write(&staging, script)
            .map_err(|error| format!("write staging script failed: {error}"))?;
        let mut permissions = std::fs::metadata(&staging)
            .map_err(|error| format!("stat staging script failed: {error}"))?
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&staging, permissions)
            .map_err(|error| format!("chmod staging script failed: {error}"))?;
        std::fs::rename(&staging, &path)
            .map_err(|error| format!("rename staging script failed: {error}"))?;
    }
    Ok(path)
}

pub fn fake_tailscale() -> Result<std::path::PathBuf, String> {
    FAKE_TAILSCALE
        .get_or_init(|| executable("sdlc-tailscale", TAILSCALE))
        .clone()
}

pub fn write_enrollment(root: &std::path::Path) -> TestResult {
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from([REPOSITORY.to_owned()]),
        actors: std::collections::BTreeSet::from([ACTOR.to_owned()]),
    };
    std::fs::write(
        root.join("enrollment.json"),
        serde_json::to_vec(&enrollment)?,
    )?;
    Ok(())
}

pub fn config(root: &std::path::Path, tailscale: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": COORDINATOR,
        "listen": ["127.0.0.1:8095"],
        "peers": { PEER_NODE: PEER, "aspen1-1.bison-tailor.ts.net.": "aspen1" },
        "operators": [COORDINATOR],
        "tailscale": tailscale,
        "implementer": {
            "database": root.join("implementer.sqlite"),
            "enrollment": root.join("enrollment.json"),
        },
        "inventory": root.join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": COORDINATOR,
    })
}

pub struct ApiCall<'a> {
    pub machine: &'a str,
    pub method: &'a str,
    pub path: &'a str,
    pub body: Option<serde_json::Value>,
    pub now_ms: u64,
}

pub fn call(service: &kiln_fleet::api::Service, spec: ApiCall<'_>) -> kiln_fleet::http::Response {
    let req = kiln_fleet::http::Request {
        method: spec.method.to_owned(),
        path: spec.path.to_owned(),
        query: None,
        body: spec
            .body
            .map(|value| value.to_string().into_bytes())
            .unwrap_or_default(),
        headers: Vec::new(),
        authorization: None,
        if_none_match: None,
    };
    service.route(spec.machine, &req, spec.now_ms)
}

pub fn sample_remediation_report() -> serde_json::Value {
    serde_json::json!({
        "repository": "OnixResearch/kiln",
        "branch": "main",
        "revision": "0123456789abcdef0123456789abcdef01234567",
        "candidate_id": "cand-live-remediate-1",
        "source": {
            "kind": "check_gate",
            "gate_name": "cargo-test"
        },
        "error_summary": "test fleet::api::smoke failed with assertion error",
        "log_tail": "assertion left == right failed",
        "eval_warnings": ["unused import"]
    })
}

pub fn sample_autoscale_spec(max_hourly_budget_cents: u64) -> serde_json::Value {
    serde_json::json!({
        "pool_id": "nix-builders",
        "provider": "micro_vm_pool",
        "min_workers": 1,
        "max_workers": 8,
        "target_queue_per_worker": 2,
        "scale_up_cooldown_ms": 30_000,
        "scale_down_cooldown_ms": 60_000,
        "max_scale_step": 4,
        "unit_cost_cents_per_hour": 100,
        "max_hourly_budget_cents": max_hourly_budget_cents
    })
}
