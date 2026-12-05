//! Pure FCIS diagnostic evaluator and formatter for `kiln doctor`.
//!
//! No filesystem, process, or network I/O lives in this module: imperative
//! probes in `doctor::mod` collect [`FactoryProbeFacts`] and hand them here
//! for deterministic evaluation and rendering.

use std::path::PathBuf;

/// Default Mantle store prefix checked by `kiln doctor`.
pub(crate) const DEFAULT_MANTLE_STORE_PREFIX: &str = "/mantle/store";

/// Candidate Unix socket paths for `mantle-rust-cache`.
pub(crate) const MANTLE_RUST_CACHE_SOCKET_CANDIDATES: [&str; 2] = [
    "/run/mantle-rust-cache/cache.sock",
    "/run/mantle/rust-cache.sock",
];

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
    pub(crate) kiln_fleet_binary: Option<PathBuf>,
    pub(crate) kiln_fleet_url: Option<String>,
    pub(crate) kiln_fleet_reachable: Option<Result<String, String>>,
    pub(crate) branchfs_binary: Option<PathBuf>,
    pub(crate) fuse_device_present: bool,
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
    let mut checks = Vec::with_capacity(5);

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
    checks.push(match (&facts.kiln_fleet_reachable, &facts.kiln_fleet_binary) {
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
    });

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
