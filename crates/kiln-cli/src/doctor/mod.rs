//! Workspace and host diagnostics (`kiln doctor`).
//!
//! Argument parsing, `kiln.json` (`kiln.factory-workspace.v1`) schema and path
//! collection, and report evaluation/rendering live in pure functions; file
//! reads, profile loading, and tool lookups stay in the imperative shell.

mod config;
pub(crate) mod core;
mod fleet;
mod inspect;
mod report;
#[cfg(test)]
mod tests;

pub(crate) const USAGE: &str = "\
usage: kiln doctor [--config PATH] [--fleet-url URL] [--json]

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
    Run {
        config: Option<std::path::PathBuf>,
        fleet_url: Option<String>,
        is_json: bool,
    },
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
    let Action::Run {
        config,
        fleet_url,
        is_json,
    } = action
    else {
        println!("{USAGE}");
        return EXIT_OK;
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
    let mantle_store_prefix = context
        .mantle_store
        .clone()
        .unwrap_or_else(|| std::path::PathBuf::from(core::DEFAULT_MANTLE_STORE_PREFIX));
    let mantle_store_exists = mantle_store_prefix.is_dir();
    let mantle_store_writable = mantle_store_exists
        && std::fs::metadata(&mantle_store_prefix)
            .is_ok_and(|meta| !meta.permissions().readonly());

    let mantle_rust_cache_socket = core::MANTLE_RUST_CACHE_SOCKET_CANDIDATES
        .iter()
        .map(std::path::PathBuf::from)
        .find(|path| path.exists());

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
        kiln_fleet_binary,
        kiln_fleet_url: fleet_url.map(str::to_owned),
        kiln_fleet_reachable,
        branchfs_binary,
        fuse_device_present,
    }
}

fn find_tool(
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
