use std::os::unix::fs::PermissionsExt as _;

pub const COORDINATOR: &str = "britton-desktop";
pub const PEER: &str = "aspen3";
pub const PEER_TWO: &str = "aspen1";
const PEER_NODE: &str = "aspen3-1.bison-tailor.ts.net.";
const REPOSITORY: &str = "onix/kiln";
const ACTOR: &str = "operator";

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
        .get_or_init(|| {
            executable(
                "tailscale",
                "#!/bin/sh\nprintf '{\"Node\":{\"Name\":\"aspen3-1.bison-tailor.ts.net.\"}}\\n'\n",
            )
        })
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
        "peers": { PEER_NODE: PEER, "aspen1-1.bison-tailor.ts.net.": PEER_TWO },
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

pub fn test_service() -> TestResult<(tempfile::TempDir, kiln_fleet::api::Service)> {
    let dir = tempfile::tempdir()?;
    write_enrollment(dir.path())?;
    let tailscale = fake_tailscale()?;
    let document = config(dir.path(), &tailscale);
    let bytes = serde_json::to_vec(&document)?;
    let fleet_config = kiln_fleet::config::FleetConfig::from_json(&bytes)?;
    let service = kiln_fleet::api::Service::new(fleet_config)?;
    Ok((dir, service))
}

pub fn req(
    method: &str,
    path: &str,
    query: Option<&str>,
    body: Option<serde_json::Value>,
) -> TestResult<kiln_fleet::http::Request> {
    let encoded_body = match body {
        Some(value) => serde_json::to_vec(&value)?,
        None => Vec::new(),
    };
    Ok(kiln_fleet::http::Request {
        method: method.to_owned(),
        path: path.to_owned(),
        query: query.map(str::to_owned),
        body: encoded_body,
        headers: Vec::new(),
        authorization: None,
        if_none_match: None,
    })
}

pub fn attach_and_request_finish(
    service: &kiln_fleet::api::Service,
    attempt_id: &str,
    keys: &[kiln_fleet_core::finalizers::FinalizerKey],
    base_ms: u64,
) -> TestResult {
    let mut store = service.store.open_coordinator()?;
    let mut ts = base_ms;
    for key in keys {
        let _record = store.fleet_step_finalizer(
            attempt_id,
            kiln_fleet_core::finalizers::FinalizerCommand::Attach { key: *key },
            ts,
        )?;
        ts = ts.saturating_add(1);
    }
    let _record = store.fleet_step_finalizer(
        attempt_id,
        kiln_fleet_core::finalizers::FinalizerCommand::RequestFinish {
            target: kiln_fleet_core::finalizers::TargetOutcome::Succeeded,
            now_ms: ts,
        },
        ts,
    )?;
    Ok(())
}
