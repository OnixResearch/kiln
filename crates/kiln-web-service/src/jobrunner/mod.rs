//! Source-bound fixed-profile job shell with an empty ambient environment.
//! An explicitly selected namespace policy confines reviewed commands; absent
//! that policy they retain the worker account's filesystem/network authority.
//! Bounded Exec owns deadlines, cancellation and the helper's process group.
//! The per-step helper observes its sole child's resources; private bounded
//! transports publish command output before completion.

pub mod cache;
pub(crate) mod exec;
pub mod materialize;
pub mod molten_dag;
pub(crate) mod rpc;
mod runner;
#[cfg(test)]
mod runner_tests;
pub mod slice_and_triage;
pub mod triage_store;
pub mod writeback;

pub use exec::cfg::{SourceContext, Step, WorkerProfile};
pub use kiln_cairn_service::source_auth;
pub use kiln_review_service::files;
pub use molten_dag::{
    MoltenDagExecutionSummary, MoltenDagHostPool, MoltenJobDagSession, MoltenStepSpec,
};
pub use rpc::{ExecutionBinding, ExecutionLogUpload, LogBounds, ServiceClient, ServiceConnection};
pub use runner::{JobExecutionReport, run_job, run_job_with_launch, run_job_with_slice};
pub use slice_and_triage::{
    EnrichedJobTriageAction, EnrichedTriageError, JobSlicePlan, JobTriageAction,
    plan_job_affected_slice, triage_failed_job, triage_failed_job_with_mneme,
};
pub use triage_store::{FleetSubmissionStatus, JobFailureHandoffRecord};

/// Return `true` when `path` is absolute and contains no `.` or `..` components.
pub(in crate::jobrunner) fn is_clean_absolute_path(path: &std::path::Path) -> bool {
    path.is_absolute()
        && !path.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
}

/// Entry point for the worker heartbeat CLI subcommand.
pub fn heartbeat_cli_main(arguments: impl Iterator<Item = String>) -> i32 {
    rpc::beat::cli_main(arguments)
}

/// Fixed per-step observation helper selected before normal CLI parsing.
pub fn stream_child_main(arguments: impl Iterator<Item = std::ffi::OsString>) -> i32 {
    exec::pipe::child_main(arguments)
}

// r[impl kiln.web.worker]
pub fn load_profile(path: &std::path::Path, identity: &str) -> Result<WorkerProfile, String> {
    if !exec::cfg::hex(identity, 32) {
        return Err("worker profile identity invalid".into());
    }
    let absolute;
    let path = if path.is_absolute() {
        path
    } else {
        absolute = crate::host::current_dir()
            .map_err(|_| "worker profile directory unavailable")?
            .join(path);
        &absolute
    };
    let bytes = files::regular(path, exec::cfg::MAX_PROFILE_BYTES, false)?;
    if blake3::hash(&bytes).to_hex().as_str() != identity {
        return Err("worker original profile identity mismatch".into());
    }
    let profile: WorkerProfile =
        serde_json::from_slice(&bytes).map_err(|error| describe_profile_json_error(&error))?;
    profile.admit()?;
    Ok(profile)
}

/// Fixed-shape diagnostic for a profile that does not deserialize. It names the
/// missing, unknown or duplicated field and the position of any invalid value,
/// but never echoes a value from the profile (a mistyped value is reported as
/// the expected shape at its line and column).
fn describe_profile_json_error(error: &serde_json::Error) -> String {
    let text = error.to_string();
    let position = format!("line {} column {}", error.line(), error.column());
    for (prefix, label) in [
        ("missing field `", "missing field"),
        ("unknown field `", "unknown field"),
        ("duplicate field `", "duplicate field"),
    ] {
        if let Some((name, _)) = text
            .strip_prefix(prefix)
            .and_then(|rest| rest.split_once('`'))
        {
            return format!("worker profile JSON invalid: {label} `{name}` ({position})");
        }
    }
    match error.classify() {
        serde_json::error::Category::Data => {
            let shape = text
                .split_once(", expected ")
                .map_or("a valid value", |(_, rest)| {
                    rest.rsplit_once(" at line ").map_or(rest, |(head, _)| head)
                });
            format!("worker profile JSON invalid: expected {shape} ({position})")
        }
        serde_json::error::Category::Eof => {
            "worker profile JSON invalid: unexpected end of input".to_owned()
        }
        serde_json::error::Category::Syntax | serde_json::error::Category::Io => {
            format!("worker profile JSON invalid: not valid JSON ({position})")
        }
    }
}

struct CliJobArgs {
    profile_path: String,
    identity: String,
    changed_paths: Vec<String>,
    base_revision: Option<String>,
}

fn parse_cli_args(mut arguments: impl Iterator<Item = String>) -> Result<CliJobArgs, ()> {
    let mut profile_path = None;
    let mut identity = None;
    let mut changed_paths = Vec::new();
    let mut base_revision = None;

    while let Some(flag) = arguments.next() {
        match flag.as_str() {
            "--profile" => {
                if profile_path.is_some() {
                    return Err(());
                }
                profile_path = Some(arguments.next().ok_or(())?);
            }
            "--identity" => {
                if identity.is_some() {
                    return Err(());
                }
                identity = Some(arguments.next().ok_or(())?);
            }
            "--changed-paths" => {
                let raw = arguments.next().ok_or(())?;
                for item in raw
                    .split([',', '\n'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    changed_paths.push(item.to_owned());
                }
            }
            "--base-revision" => {
                if base_revision.is_some() {
                    return Err(());
                }
                base_revision = Some(arguments.next().ok_or(())?);
            }
            _ => return Err(()),
        }
    }

    match (profile_path, identity) {
        (Some(profile_path), Some(identity)) => Ok(CliJobArgs {
            profile_path,
            identity,
            changed_paths,
            base_revision,
        }),
        _ => Err(()),
    }
}

/// Parse arguments after the parent's `job` selector.
pub fn cli_main(arguments: impl Iterator<Item = String>) -> i32 {
    let Ok(parsed) = parse_cli_args(arguments) else {
        eprintln!(
            "usage: kiln-web-service job --profile <JSON path> --identity <original-profile BLAKE3> [--changed-paths <csv>] [--base-revision <sha>]"
        );
        return 2;
    };
    let cancellation = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut registrations = Vec::with_capacity(2);
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        match signal_hook::flag::register(signal, cancellation.clone()) {
            Ok(id) => registrations.push(id),
            Err(_) => {
                for id in registrations {
                    signal_hook::low_level::unregister(id);
                }
                eprintln!("kiln worker: signal registration failed");
                return 1;
            }
        }
    }
    let result = (|| {
        let profile = load_profile(std::path::Path::new(&parsed.profile_path), &parsed.identity)?;
        let context = SourceContext::from_environment()?;
        run_job_with_launch(
            &profile,
            &context,
            &cancellation,
            &parsed.changed_paths,
            parsed.base_revision.as_deref(),
        )
    })();
    for id in registrations {
        signal_hook::low_level::unregister(id);
    }
    match result {
        Ok(code) => code,
        Err(error) => {
            // All diagnostics are fixed worker-owned strings; never format a
            // provider/HTTP/child error, credential, request body or argv.
            eprintln!("kiln worker: {error}");
            if cancellation.load(std::sync::atomic::Ordering::SeqCst) {
                130
            } else {
                1
            }
        }
    }
}

pub(crate) fn step_runtime_environment(
    step: &Step,
    context: &SourceContext,
    runbook: Option<&crate::runbooks::RunbookRunBinding>,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut env = step.environment.clone();
    if let Some(runbook) = runbook {
        for (key, value) in [
            ("LATTICE_SOURCE_PROVIDER", context.provider.as_str()),
            ("LATTICE_SOURCE_REPOSITORY", context.repository.as_str()),
            ("LATTICE_SOURCE_REVISION", context.revision.as_str()),
        ] {
            if env.contains_key(key) {
                return Err("worker step environment collides with source context".into());
            }
            env.insert(key.to_owned(), value.to_owned());
        }
        if let Some(node_env) = runbook.env_bindings.get(&step.node_id) {
            for (key, value) in node_env {
                if !crate::runbooks::valid_param_env_key(key)
                    || value.len() > crate::runbooks::MAX_PARAM_ENV_VALUE_BYTES
                    || value.contains('\0')
                    || env.contains_key(key)
                {
                    return Err("worker runbook parameter binding invalid".into());
                }
                env.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(env)
}

pub(crate) fn finish_step(code: i32, ingress: Result<(), String>) -> Result<i32, String> {
    // A real child failure, timeout or cancellation remains authoritative even
    // when its captured output cannot be admitted. Success requires ingress.
    if code != 0 {
        if ingress.is_err() {
            eprintln!("kiln worker: failed step output could not be admitted");
        }
        return Ok(code);
    }
    ingress?;
    Ok(0)
}
