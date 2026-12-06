//! Pure FCIS diagnostic evaluator and formatter for `kiln doctor`.
//!
//! No filesystem, process, or network I/O lives in this module: imperative
//! probes in `doctor::mod` collect [`FactoryProbeFacts`] and hand them here
//! for deterministic evaluation and rendering.

use std::path::{Path, PathBuf};

/// Default Mantle store prefix checked by `kiln doctor`.
pub(crate) const DEFAULT_MANTLE_STORE_PREFIX: &str = "/mantle/store";

/// Default Mantle store directory candidates checked when no existing env override is present.
pub(crate) const MANTLE_STORE_CANDIDATES: [&str; 2] =
    ["/var/lib/kiln-mantle/store", DEFAULT_MANTLE_STORE_PREFIX];

/// Candidate Unix socket paths for `mantle-rust-cache`.
pub(crate) const MANTLE_RUST_CACHE_SOCKET_CANDIDATES: [&str; 3] = [
    "/run/mantle-rust-cache/daemon.sock",
    "/run/mantle-rust-cache/cache.sock",
    "/run/mantle/rust-cache.sock",
];

/// Default peers configuration path for the local Mantle CAS HTTP service.
pub(crate) const DEFAULT_MANTLE_CAS_PEERS_FILE: &str = "/etc/kiln/mantle-cas-peers.json";

/// Fallback loopback address for the local Mantle CAS HTTP health probe.
pub(crate) const DEFAULT_MANTLE_CAS_LOOPBACK_ADDR: &str = "127.0.0.1:7780";

/// Default TCP port for the Mantle CAS HTTP service.
pub(crate) const MANTLE_CAS_DEFAULT_PORT: u16 = 7780;

/// Health check endpoint path on the Mantle CAS HTTP service.
pub(crate) const MANTLE_CAS_HEALTH_PATH: &str = "/v1/cas/health";

/// Bounded connect/read/write timeout in milliseconds for the local CAS HTTP health probe.
pub(crate) const MANTLE_CAS_PROBE_TIMEOUT_MS: u64 = 250;

/// FUSE kernel device path required for BranchFS workspaces.
pub(crate) const FUSE_DEVICE_PATH: &str = "/dev/fuse";

/// Candidate executable names for the BranchFS FUSE binary.
pub(crate) const BRANCHFS_BINARY_CANDIDATES: [&str; 2] = ["kiln-branchfs-fuse", "branchfs"];

/// Deterministic exit code for a healthy doctor report.
pub(crate) const EXIT_HEALTHY: i32 = 0;

/// Deterministic exit code for a degraded/actionable doctor report.
pub(crate) const EXIT_DEGRADED: i32 = 1;

/// Severity policy for local Factory host probes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FactoryProbePolicy {
    /// Advisory mode for unconfigured/sandboxed hosts: missing optional host
    /// mounts (`/mantle/store`, `/dev/fuse`) emit actionable warnings while
    /// explicit reachability or service failures still emit errors.
    Advisory,
    /// Strict Factory host mode: missing `/mantle/store` when `mantle` is
    /// installed, missing `/dev/fuse` when `branchfs` is installed, or missing
    /// `mantle-rust-cache` socket/service emit errors.
    Strict,
}

/// Pure snapshot of local Factory host probe observations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FactoryProbeFacts {
    pub(crate) mantle_binary: Option<PathBuf>,
    pub(crate) mantle_store_prefix: PathBuf,
    pub(crate) mantle_store_exists: bool,
    pub(crate) mantle_store_writable: bool,
    pub(crate) mantle_rust_cache_socket: Option<PathBuf>,
    pub(crate) mantle_rust_cache_service_active: Option<bool>,
    pub(crate) mantle_cas_http_health: Option<Result<String, String>>,
    pub(crate) kiln_fleet_binary: Option<PathBuf>,
    pub(crate) kiln_fleet_url: Option<String>,
    pub(crate) kiln_fleet_reachable: Option<Result<String, String>>,
    pub(crate) branchfs_binary: Option<PathBuf>,
    pub(crate) fuse_device_present: bool,
}

/// Purely build ordered, deduplicated Mantle store directory candidates from
/// environment overrides (`KILN_MANTLE_STORE_DIR`, `KILN_MANTLE_STORE`) and
/// standard host store paths (`/var/lib/kiln-mantle/store`, `/mantle/store`).
#[must_use]
pub(crate) fn resolve_mantle_store_candidates(
    env_store_dir: Option<&Path>,
    env_store: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::with_capacity(MANTLE_STORE_CANDIDATES.len() + 2);
    for raw in [env_store_dir, env_store].into_iter().flatten() {
        if !raw.as_os_str().is_empty() && !candidates.iter().any(|existing| existing == raw) {
            candidates.push(raw.to_path_buf());
        }
    }
    for default_path in MANTLE_STORE_CANDIDATES {
        let candidate = PathBuf::from(default_path);
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    candidates
}

/// Purely select the active Mantle store prefix from ordered candidates using a
/// directory-existence predicate. Falls back to the first explicit env override
/// or [`DEFAULT_MANTLE_STORE_PREFIX`] when no candidate exists.
#[must_use]
pub(crate) fn select_mantle_store_prefix(
    env_store_dir: Option<&Path>,
    env_store: Option<&Path>,
    mut is_dir: impl FnMut(&Path) -> bool,
) -> (PathBuf, bool) {
    let candidates = resolve_mantle_store_candidates(env_store_dir, env_store);
    for candidate in &candidates {
        if is_dir(candidate) {
            return (candidate.clone(), true);
        }
    }
    let fallback = env_store_dir
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| env_store.filter(|path| !path.as_os_str().is_empty()))
        .map_or_else(
            || PathBuf::from(DEFAULT_MANTLE_STORE_PREFIX),
            Path::to_path_buf,
        );
    (fallback, false)
}

/// Purely build ordered, deduplicated Unix socket candidates for
/// `mantle-rust-cache` from environment overrides (`MANTLE_RUST_CACHE_SOCKET`,
/// `KILN_MANTLE_RUST_CACHE_SOCKET`) and standard runtime socket paths.
#[must_use]
pub(crate) fn resolve_mantle_rust_cache_socket_candidates(
    env_socket: Option<&Path>,
    kiln_env_socket: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::with_capacity(MANTLE_RUST_CACHE_SOCKET_CANDIDATES.len() + 2);
    for raw in [env_socket, kiln_env_socket].into_iter().flatten() {
        if !raw.as_os_str().is_empty() && !candidates.iter().any(|existing| existing == raw) {
            candidates.push(raw.to_path_buf());
        }
    }
    for default_path in MANTLE_RUST_CACHE_SOCKET_CANDIDATES {
        let candidate = PathBuf::from(default_path);
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    candidates
}

/// Purely parse `kiln.mantle-cas-peers.v1` JSON and resolve candidate
/// `host:port` targets for the local host's Mantle CAS HTTP service, always
/// including `127.0.0.1:7780` as a loopback fallback.
#[must_use]
pub(crate) fn resolve_local_cas_http_targets(
    peers_json: Option<&str>,
    local_hostname: Option<&str>,
) -> Vec<String> {
    let mut targets = Vec::with_capacity(2);
    let normalized_host = local_hostname
        .map(str::trim)
        .filter(|host| !host.is_empty());
    let short_host = normalized_host.map(|host| host.split('.').next().unwrap_or(host));

    if let (Some(raw), Some(host)) = (peers_json, normalized_host)
        && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(raw)
        && let Some(peers) = parsed.get("peers").and_then(serde_json::Value::as_array)
    {
        for peer in peers {
            let peer_host = peer
                .get("host")
                .and_then(serde_json::Value::as_str)
                .map(str::trim);
            let matches_local = peer_host.is_some_and(|candidate| {
                candidate == host || short_host.is_some_and(|short| candidate == short)
            });
            if !matches_local {
                continue;
            }
            if let Some(target) = extract_cas_peer_target(peer)
                && !targets.contains(&target)
            {
                targets.push(target);
            }
        }
    }

    let loopback = DEFAULT_MANTLE_CAS_LOOPBACK_ADDR.to_owned();
    if !targets.contains(&loopback) {
        targets.push(loopback);
    }
    targets
}

fn extract_cas_peer_target(peer: &serde_json::Value) -> Option<String> {
    if let Some(endpoint) = peer
        .get("cache_endpoint")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let stripped = endpoint
            .strip_prefix("http://")
            .or_else(|| endpoint.strip_prefix("https://"))
            .unwrap_or(endpoint);
        let authority = stripped.split('/').next().unwrap_or(stripped).trim();
        if !authority.is_empty() {
            if authority.contains(':') {
                return Some(authority.to_owned());
            }
            return Some(format!("{authority}:{MANTLE_CAS_DEFAULT_PORT}"));
        }
    }

    let address = peer
        .get("address")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    if address.contains(':') {
        Some(address.to_owned())
    } else {
        Some(format!("{address}:{MANTLE_CAS_DEFAULT_PORT}"))
    }
}

/// Purely evaluate a raw HTTP response from `GET /v1/cas/health`.
pub(crate) fn parse_cas_health_response(response: &str) -> Result<String, String> {
    let Some(status_line) = response
        .lines()
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    else {
        return Err("empty HTTP response".to_owned());
    };
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    let status_code = parts.next().unwrap_or("");
    if version.starts_with("HTTP/1.") && status_code == "200" {
        Ok(status_line.to_owned())
    } else {
        Err(format!("unexpected status `{status_line}`"))
    }
}

/// Purely evaluate Factory host probe facts into actionable diagnostic checks.
#[must_use]
pub(crate) fn evaluate_factory_probes(
    facts: &FactoryProbeFacts,
    policy: FactoryProbePolicy,
) -> Vec<super::Check> {
    let missing_host_dep_severity = match policy {
        FactoryProbePolicy::Advisory => super::CheckSeverity::Warning,
        FactoryProbePolicy::Strict => super::CheckSeverity::Error,
    };
    let mut checks = Vec::with_capacity(6);

    // 1. mantle binary
    checks.push(match &facts.mantle_binary {
        Some(path) => super::Check {
            name: "factory.mantle.binary".to_owned(),
            severity: super::CheckSeverity::Ok,
            detail: format!("found at {}", path.display()),
        },
        None => super::Check {
            name: "factory.mantle.binary".to_owned(),
            severity: super::CheckSeverity::Warning,
            detail: "mantle binary not found on PATH; install mantle or add it to PATH".to_owned(),
        },
    });

    // 2. mantle store prefix (/mantle/store)
    let store_display = facts.mantle_store_prefix.display();
    checks.push(
        match (
            facts.mantle_store_exists,
            facts.mantle_store_writable,
            facts.mantle_binary.is_some(),
        ) {
            (true, true, _) => super::Check {
                name: "factory.mantle.store".to_owned(),
                severity: super::CheckSeverity::Ok,
                detail: format!("prefix {store_display} is present and writable"),
            },
            (true, false, _) => super::Check {
                name: "factory.mantle.store".to_owned(),
                severity: super::CheckSeverity::Warning,
                detail: format!(
                    "prefix {store_display} exists but is not writable by current user; check permissions"
                ),
            },
            (false, _, true) => super::Check {
                name: "factory.mantle.store".to_owned(),
                severity: missing_host_dep_severity,
                detail: format!(
                    "mantle store prefix {store_display} is missing; create it or set KILN_MANTLE_STORE"
                ),
            },
            (false, _, false) => super::Check {
                name: "factory.mantle.store".to_owned(),
                severity: super::CheckSeverity::Warning,
                detail: format!(
                    "mantle store prefix {store_display} not present (mantle binary not installed)"
                ),
            },
        },
    );

    // 3. mantle-rust-cache socket / service
    checks.push(
        match (
            &facts.mantle_rust_cache_socket,
            facts.mantle_rust_cache_service_active,
        ) {
            (Some(sock), Some(false)) => super::Check {
                name: "factory.mantle_rust_cache".to_owned(),
                severity: super::CheckSeverity::Error,
                detail: format!(
                    "stale socket at {} while mantle-rust-cache.service is inactive; restart mantle-rust-cache.service",
                    sock.display()
                ),
            },
            (Some(sock), _) => super::Check {
                name: "factory.mantle_rust_cache".to_owned(),
                severity: super::CheckSeverity::Ok,
                detail: format!("socket ready at {}", sock.display()),
            },
            (None, Some(true)) => super::Check {
                name: "factory.mantle_rust_cache".to_owned(),
                severity: super::CheckSeverity::Ok,
                detail: "mantle-rust-cache.service is active".to_owned(),
            },
            (None, Some(false)) => super::Check {
                name: "factory.mantle_rust_cache".to_owned(),
                severity: super::CheckSeverity::Error,
                detail:
                    "mantle-rust-cache.service is inactive and socket is missing; start mantle-rust-cache.service"
                        .to_owned(),
            },
            (None, None) => super::Check {
                name: "factory.mantle_rust_cache".to_owned(),
                severity: missing_host_dep_severity,
                detail:
                    "mantle-rust-cache socket not detected; start mantle-rust-cache.service to enable shared Rust caching"
                        .to_owned(),
            },
        },
    );

    // 4. kiln-fleet reachability / binary
    checks.push(
        match (&facts.kiln_fleet_reachable, &facts.kiln_fleet_binary) {
            (Some(Ok(summary)), _) => super::Check {
                name: "factory.kiln_fleet".to_owned(),
                severity: super::CheckSeverity::Ok,
                detail: format!("reachable ({summary})"),
            },
            (Some(Err(err)), _) => {
                let target = facts
                    .kiln_fleet_url
                    .as_deref()
                    .unwrap_or("configured fleet URL");
                super::Check {
                    name: "factory.kiln_fleet".to_owned(),
                    severity: super::CheckSeverity::Error,
                    detail: format!("unreachable at {target}: {err}; check kiln-fleet.service"),
                }
            }
            (None, Some(path)) => super::Check {
                name: "factory.kiln_fleet".to_owned(),
                severity: super::CheckSeverity::Ok,
                detail: format!(
                    "binary found at {} (pass --fleet-url to probe live reachability)",
                    path.display()
                ),
            },
            (None, None) => super::Check {
                name: "factory.kiln_fleet".to_owned(),
                severity: super::CheckSeverity::Warning,
                detail:
                    "kiln-fleet binary not found beside kiln or on PATH; deploy kiln client package"
                        .to_owned(),
            },
        },
    );

    // 5. branchfs binary & /dev/fuse readiness
    checks.push(match (&facts.branchfs_binary, facts.fuse_device_present) {
        (Some(path), true) => super::Check {
            name: "factory.branchfs".to_owned(),
            severity: super::CheckSeverity::Ok,
            detail: format!("binary at {} and {FUSE_DEVICE_PATH} ready", path.display()),
        },
        (Some(path), false) => super::Check {
            name: "factory.branchfs".to_owned(),
            severity: missing_host_dep_severity,
            detail: format!(
                "binary found at {} but {FUSE_DEVICE_PATH} is missing; load the fuse kernel module",
                path.display()
            ),
        },
        (None, true) => super::Check {
            name: "factory.branchfs".to_owned(),
            severity: super::CheckSeverity::Warning,
            detail: format!(
                "branchfs binary (kiln-branchfs-fuse) not found on PATH ({FUSE_DEVICE_PATH} is ready)"
            ),
        },
        (None, false) => super::Check {
            name: "factory.branchfs".to_owned(),
            severity: super::CheckSeverity::Warning,
            detail: format!(
                "branchfs binary not found and {FUSE_DEVICE_PATH} missing; deploy kiln client package and enable FUSE"
            ),
        },
    });

    // 6. local mantle-cas-http :7780 health (advisory)
    checks.push(match &facts.mantle_cas_http_health {
        Some(Ok(summary)) => super::Check {
            name: "factory.mantle_cas_http".to_owned(),
            severity: super::CheckSeverity::Ok,
            detail: format!("mantle-cas-http :7780 healthy ({summary})"),
        },
        Some(Err(err)) => super::Check {
            name: "factory.mantle_cas_http".to_owned(),
            severity: super::CheckSeverity::Warning,
            detail: format!(
                "mantle-cas-http :7780 unreachable ({err}); check mantle-cas-http.service"
            ),
        },
        None => super::Check {
            name: "factory.mantle_cas_http".to_owned(),
            severity: super::CheckSeverity::Warning,
            detail: format!(
                "mantle-cas-http :7780 not probed; check {DEFAULT_MANTLE_CAS_PEERS_FILE} or mantle-cas-http.service"
            ),
        },
    });

    checks
}

/// Deterministic process exit code for a [`super::Report`]: `0` healthy, `1` degraded.
#[must_use]
pub(crate) const fn exit_code_for(report: &super::Report) -> i32 {
    if report.is_ok {
        EXIT_HEALTHY
    } else {
        EXIT_DEGRADED
    }
}

/// Render an actionable diagnostic summary preserving `[ok]`/`[warn]`/`[error]`
/// line prefixes and appending deterministic severity counts.
#[must_use]
pub(crate) fn render_diagnostic_summary(report: &super::Report) -> String {
    let mut ok_count: usize = 0;
    let mut warn_count: usize = 0;
    let mut error_count: usize = 0;

    let mut lines = Vec::with_capacity(report.checks.len() + 2);
    for check in &report.checks {
        let tag = match check.severity {
            super::CheckSeverity::Ok => {
                ok_count = ok_count.saturating_add(1);
                "ok"
            }
            super::CheckSeverity::Warning => {
                warn_count = warn_count.saturating_add(1);
                "warn"
            }
            super::CheckSeverity::Error => {
                error_count = error_count.saturating_add(1);
                "error"
            }
        };
        lines.push(format!("[{tag}] {}: {}", check.name, check.detail));
    }
    if !lines.is_empty() {
        lines.push(String::new());
    }
    lines.push(format!(
        "status: {} (ok={ok_count} warn={warn_count} error={error_count})",
        if report.is_ok { "ok" } else { "failed" }
    ));
    lines.join("\n")
}
