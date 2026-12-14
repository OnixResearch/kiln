//! Workspace and host diagnostics (`kiln doctor`).
//!
//! Argument parsing, `kiln.json` (`kiln.factory-workspace.v1`) schema and path
//! collection, and report evaluation/rendering live in pure functions; file
//! reads, profile loading, and tool lookups stay in the imperative shell.

mod config;
pub(crate) mod core;
mod fleet;
pub(crate) mod host;
mod inspect;
mod report;
#[cfg(test)]
mod tests;

pub(crate) const USAGE: &str = "\
usage: kiln doctor [--config PATH] [--fleet-url URL] [--json]
       kiln doctor host <host> [--json] [--claims-url URL] [--user UID_OR_NAME]

subcommands:
  host <host>       run 5-section forensic diagnostics on a target NixOS host

options:
  --config PATH     path to kiln.json (kiln.factory-workspace.v1) to validate
  --fleet-url URL   optional live kiln-fleet URL to check drift, pauses & finalizers
  --json            emit machine-readable JSON report on stdout
  --help, -h        print this text";

pub(crate) const REPORT_SCHEMA_V1: &str = "kiln.doctor-report.v1";

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Help,
    HostHelp,
    Run {
        config: Option<std::path::PathBuf>,
        fleet_url: Option<String>,
        is_json: bool,
    },
    Host(host::HostArgs),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Error {
    Usage(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CheckSeverity {
    Ok,
    Warning,
    Error,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Check {
    pub(crate) name: String,
    pub(crate) severity: CheckSeverity,
    pub(crate) detail: String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Report {
    pub(crate) schema: String,
    #[serde(rename = "ok")]
    pub(crate) is_ok: bool,
    pub(crate) checks: Vec<Check>,
}

/// Parse `kiln doctor` arguments without touching the filesystem.
pub(crate) fn parse_args(arguments: impl Iterator<Item = String>) -> Result<Action, Error> {
    let mut args: Vec<String> = arguments.collect();
    if args.first().is_some_and(|arg| arg == "host") {
        let mut iter = args.into_iter();
        let _sub = iter.next();
        return host::parse_host_args(iter);
    }
    if args.len() == 1
        && args
            .first()
            .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h" | "help"))
    {
        return Ok(Action::Help);
    }

    let mut config: Option<std::path::PathBuf> = None;
    let mut fleet_url: Option<String> = None;
    let mut is_json = false;
    let mut iter = args.drain(..);
    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--config" => {
                if config.is_some() {
                    return Err(Error::Usage(USAGE.to_owned()));
                }
                let value = iter
                    .next()
                    .filter(|value| !value.is_empty() && !value.starts_with("--"))
                    .ok_or_else(|| Error::Usage(USAGE.to_owned()))?;
                config = Some(std::path::PathBuf::from(value));
            }
            "--fleet-url" => {
                if fleet_url.is_some() {
                    return Err(Error::Usage(USAGE.to_owned()));
                }
                let value = iter
                    .next()
                    .filter(|value| {
                        !value.is_empty()
                            && !value.starts_with("--")
                            && (value.starts_with("http://") || value.starts_with("https://"))
                    })
                    .ok_or_else(|| Error::Usage(USAGE.to_owned()))?;
                fleet_url = Some(value.trim_end_matches('/').to_owned());
            }
            "--json" => {
                if is_json {
                    return Err(Error::Usage(USAGE.to_owned()));
                }
                is_json = true;
            }
            "--help" | "-h" => return Err(Error::Usage(USAGE.to_owned())),
            _ => return Err(Error::Usage(USAGE.to_owned())),
        }
    }

    Ok(Action::Run {
        config,
        fleet_url,
        is_json,
    })
}

/// Imperative shell entry point for `kiln doctor`.
pub(crate) fn run(
    arguments: impl Iterator<Item = String>,
    context: &crate::runtime::ProcessContext,
) -> i32 {
    let action = match parse_args(arguments) {
        Ok(action) => action,
        Err(Error::Usage(usage)) => {
            eprintln!("{usage}");
            return EXIT_USAGE;
        }
    };
    let (config, fleet_url, is_json) = match action {
        Action::Help => {
            println!("{USAGE}");
            return EXIT_OK;
        }
        Action::HostHelp => {
            println!("{}", host::HOST_USAGE);
            return EXIT_OK;
        }
        Action::Host(host_args) => {
            return host::run_host(&host_args);
        }
        Action::Run {
            config,
            fleet_url,
            is_json,
        } => (config, fleet_url, is_json),
    };

    let mut checks = Vec::new();
    if let Some(config_path) = config.as_deref() {
        checks.extend(inspect::check_workspace(config_path));
    }
    if let Some(url) = fleet_url.as_deref() {
        checks.extend(fleet::check_live(url));
    }
    let factory_facts = probe_factory_host(context, fleet_url.as_deref());
    let factory_policy = if fleet_url.is_some() {
        core::FactoryProbePolicy::Strict
    } else {
        core::FactoryProbePolicy::Advisory
    };
    checks.extend(core::evaluate_factory_probes(
        &factory_facts,
        factory_policy,
    ));
    checks.extend(report::check_tool_availability(context));

    let evaluated = report::evaluate(checks);
    let rendered = if is_json {
        match report::render_json(&evaluated) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("kiln doctor: {error}");
                return EXIT_FAILURE;
            }
        }
    } else {
        report::render_text(&evaluated)
    };
    println!("{rendered}");

    core::exit_code_for(&evaluated)
}

/// Thin imperative probe collecting local Factory host facts for [`core::evaluate_factory_probes`].
fn probe_factory_host(
    context: &crate::runtime::ProcessContext,
    fleet_url: Option<&str>,
) -> core::FactoryProbeFacts {
    let mantle_binary = context.find_executable_on_path("mantle");
    let env_store_dir = read_non_empty_env_path("KILN_MANTLE_STORE_DIR");
    let env_store =
        read_non_empty_env_path("KILN_MANTLE_STORE").or_else(|| context.mantle_store.clone());
    let (mantle_store_prefix, mantle_store_exists) = core::select_mantle_store_prefix(
        env_store_dir.as_deref(),
        env_store.as_deref(),
        std::path::Path::is_dir,
    );
    let mantle_store_writable = mantle_store_exists
        && std::fs::metadata(&mantle_store_prefix).is_ok_and(|meta| !meta.permissions().readonly());

    let env_rust_cache_socket = read_non_empty_env_path("MANTLE_RUST_CACHE_SOCKET");
    let kiln_env_rust_cache_socket = read_non_empty_env_path("KILN_MANTLE_RUST_CACHE_SOCKET");
    let socket_candidates = core::resolve_mantle_rust_cache_socket_candidates(
        env_rust_cache_socket.as_deref(),
        kiln_env_rust_cache_socket.as_deref(),
    );
    let mantle_rust_cache_socket = find_mantle_rust_cache_socket(&socket_candidates);

    let cas_peers_path = read_non_empty_env_path("KILN_MANTLE_CAS_PEERS_FILE")
        .unwrap_or_else(|| std::path::PathBuf::from(core::DEFAULT_MANTLE_CAS_PEERS_FILE));
    let cas_peers_json = std::fs::read_to_string(&cas_peers_path).ok();
    let local_hostname = read_local_hostname();
    let cas_targets =
        core::resolve_local_cas_http_targets(cas_peers_json.as_deref(), local_hostname.as_deref());
    let mantle_cas_http_health = Some(probe_cas_http_health_targets(
        &cas_targets,
        std::time::Duration::from_millis(core::MANTLE_CAS_PROBE_TIMEOUT_MS),
    ));

    let kiln_fleet_binary = find_tool(context, "kiln-fleet");
    let branchfs_binary = core::BRANCHFS_BINARY_CANDIDATES
        .iter()
        .find_map(|name| find_tool(context, name));
    let fuse_device_present = std::path::Path::new(core::FUSE_DEVICE_PATH).exists();

    let kiln_fleet_reachable = fleet_url.map(|url| {
        let client = ureq::AgentBuilder::new()
            .timeout_connect(std::time::Duration::from_secs(2))
            .timeout_read(std::time::Duration::from_secs(2))
            .build();
        let health_url = format!("{url}/v1/snapshot");
        match client.get(&health_url).call() {
            Ok(resp) => Ok(format!("HTTP {} at {health_url}", resp.status())),
            Err(err) => Err(err.to_string()),
        }
    });

    core::FactoryProbeFacts {
        mantle_binary,
        mantle_store_prefix,
        mantle_store_exists,
        mantle_store_writable,
        mantle_rust_cache_socket,
        mantle_rust_cache_service_active: None,
        mantle_cas_http_health,
        kiln_fleet_binary,
        kiln_fleet_url: fleet_url.map(str::to_owned),
        kiln_fleet_reachable,
        branchfs_binary,
        fuse_device_present,
    }
}

fn read_non_empty_env_path(key: &str) -> Option<std::path::PathBuf> {
    std::env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
}

fn read_local_hostname() -> Option<String> {
    for path in ["/proc/sys/kernel/hostname", "/etc/hostname"] {
        if let Ok(raw) = std::fs::read_to_string(path) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    std::env::var("HOSTNAME")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Returns `true` iff `path` exists as a Unix domain socket via `symlink_metadata`.
#[must_use]
pub(crate) fn is_unix_socket(path: &std::path::Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

/// Find the first candidate path that is a Unix domain socket.
#[must_use]
pub(crate) fn find_mantle_rust_cache_socket(
    candidates: &[std::path::PathBuf],
) -> Option<std::path::PathBuf> {
    candidates.iter().find(|path| is_unix_socket(path)).cloned()
}

/// Probe candidate `host:port` endpoints with a bounded TCP `GET /v1/cas/health`.
pub(crate) fn probe_cas_http_health_targets(
    targets: &[String],
    timeout: std::time::Duration,
) -> Result<String, String> {
    let mut last_error = "no CAS HTTP endpoints configured".to_owned();
    for target in targets {
        match probe_single_cas_http_target(target, timeout) {
            Ok(_) => return Ok(target.clone()),
            Err(err) => {
                last_error = format!("{target}: {err}");
            }
        }
    }
    Err(last_error)
}

fn probe_single_cas_http_target(
    target: &str,
    timeout: std::time::Duration,
) -> Result<String, String> {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream, ToSocketAddrs};

    let sock_addr = if let Ok(parsed) = target.parse::<SocketAddr>() {
        parsed
    } else {
        target
            .to_socket_addrs()
            .map_err(|err| format!("resolve failed: {err}"))?
            .next()
            .ok_or_else(|| "no resolved socket address".to_owned())?
    };

    let mut stream = TcpStream::connect_timeout(&sock_addr, timeout)
        .map_err(|err| format!("connect failed: {err}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|err| format!("read timeout failed: {err}"))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|err| format!("write timeout failed: {err}"))?;

    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n",
        core::MANTLE_CAS_HEALTH_PATH
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("write failed: {err}"))?;

    let mut buffer = [0_u8; 1024];
    let bytes_read = stream
        .read(&mut buffer)
        .map_err(|err| format!("read failed: {err}"))?;
    let response = String::from_utf8_lossy(buffer.get(..bytes_read).unwrap_or(&[]));
    core::parse_cas_health_response(&response)
}

pub(super) fn find_tool(
    context: &crate::runtime::ProcessContext,
    binary_name: &str,
) -> Option<std::path::PathBuf> {
    for candidate in
        crate::dispatch::resolve_sibling_candidates(context.current_exe.as_deref(), binary_name)
    {
        if candidate.components().count() > 1 {
            if crate::runtime::is_executable_file(&candidate) {
                return Some(candidate);
            }
        } else if let Some(found) = context.find_executable_on_path(binary_name) {
            return Some(found);
        }
    }
    None
}
