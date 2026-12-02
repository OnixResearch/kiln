use std::os::unix::fs::PermissionsExt as _;

pub const COORDINATOR: &str = "britton-desktop";
const PEER: &str = "aspen3";
const PEER_NODE: &str = "aspen3-1.bison-tailor.ts.net.";
const REPOSITORY: &str = "onix/kiln";
const ACTOR: &str = "operator";

const TAILSCALE: &str = r#"#!/bin/sh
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

fn fake_tailscale() -> Result<std::path::PathBuf, String> {
    FAKE_TAILSCALE
        .get_or_init(|| executable("async-wal-tailscale", TAILSCALE))
        .clone()
}

fn write_enrollment(root: &std::path::Path) -> TestResult {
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

fn config(root: &std::path::Path, tailscale: &std::path::Path) -> serde_json::Value {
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

pub struct WalFixture {
    pub directory: tempfile::TempDir,
    pub service: std::sync::Arc<kiln_fleet::api::Service>,
}

pub fn wal_fixture() -> TestResult<WalFixture> {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let tailscale = fake_tailscale()?;
    let document = config(directory.path(), &tailscale);
    let fleet_config = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = kiln_fleet::api::Service::new(fleet_config)?;
    service.store = service.store.with_wal(true);
    Ok(WalFixture {
        directory,
        service: std::sync::Arc::new(service),
    })
}

pub fn default_http_limits() -> kiln_http_shell::async_server::AsyncHttpLimits {
    kiln_http_shell::async_server::AsyncHttpLimits {
        max_header_bytes: kiln_http_shell::DEFAULT_MAX_HEADER_BYTES,
        max_headers: kiln_http_shell::DEFAULT_MAX_HEADERS,
        max_body_bytes: kiln_http_shell::DEFAULT_MAX_BODY_BYTES,
        max_connections: kiln_http_shell::async_server::MAX_CONCURRENT_CONNECTIONS,
        header_read_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::HEADER_READ_TIMEOUT_MS,
        ),
        idle_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::IDLE_KEEPALIVE_TIMEOUT_MS,
        ),
        request_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::DEFAULT_REQUEST_TIMEOUT_MS,
        ),
        graceful_shutdown_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT_MS,
        ),
    }
}

pub fn default_pool_config() -> kiln_http_shell::blocking_pool::BlockingPoolConfig {
    kiln_http_shell::blocking_pool::BlockingPoolConfig {
        reader_permits: kiln_http_shell::blocking_pool::DEFAULT_READER_PERMITS,
        writer_permits: kiln_http_shell::blocking_pool::MAX_WRITERS,
        acquire_timeout: kiln_http_shell::blocking_pool::DEFAULT_ACQUIRE_TIMEOUT,
    }
}

pub fn default_watch_config() -> kiln_http_shell::watch_hub::WatchHubConfig {
    kiln_http_shell::watch_hub::WatchHubConfig {
        max_subscribers: kiln_http_shell::watch_hub::MAX_CONCURRENT_WATCH_STREAMS,
        broadcast_capacity: kiln_http_shell::watch_hub::WATCH_BROADCAST_CAPACITY,
    }
}

pub fn run_async<F>(future: F) -> TestResult
where
    F: std::future::Future<Output = TestResult>,
{
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("failed to build tokio test runtime: {error}"))?;
    runtime.block_on(future)
}
