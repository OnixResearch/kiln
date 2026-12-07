use super::*;
use std::path::{Component, Path, PathBuf};

use kiln_microvm::backend::NetworkCapability;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineRequest {
    pub project: String,
    pub pipeline_id: String,
    pub attempt_id: String,
    pub price_id: String,
    pub class: String,
    /// Relative to work_root/<organization>/<project>; only customer source here.
    pub workspace: String,
    pub trust: String,
    /// Source event to evaluate against the plan's trigger filters; omitted
    /// requests run unconditionally, exactly as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<crate::pipelines::SourceEvent>,
    /// Approved untrusted pull-request run (or a retry of one): only
    /// untrusted-capable microVM runners, no secrets, no workload token and no
    /// cache. Omitted for trusted requests, keeping their request identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untrusted: Option<kiln_ci_core::untrusted::UntrustedProvenance>,
}

pub(super) fn workspace(
    config: &Config,
    organization: &str,
    request: &PipelineRequest,
) -> Result<PathBuf, String> {
    let relative = Path::new(&request.workspace);
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("workspace must be a customer-root relative directory".into());
    }
    let base = config
        .work_root
        .canonicalize()
        .map_err(|_| "workspace root unavailable")?;
    let scoped = base.join(organization).join(&request.project);
    let root = scoped
        .canonicalize()
        .map_err(|_| "tenant workspace root unavailable")?;
    if root != scoped {
        return Err("tenant workspace root must not traverse symlinks".into());
    }
    let path = root
        .join(relative)
        .canonicalize()
        .map_err(|_| "customer source workspace unavailable")?;
    if !path.starts_with(&root) || path == root || !path.is_dir() {
        return Err("workspace escapes customer root".into());
    }
    Ok(path)
}
// r[impl kiln.hosted.execution]
pub(super) fn admit_backend(backend: &Backend, trust: &str) -> Result<(), String> {
    if backend_capabilities(backend).network != NetworkCapability::NoDevice
        || backend_declared_network(backend).is_some_and(|network| network != "none")
    {
        return Err("backend requests a guest network device".into());
    }
    match (trust,backend) {
        ("trusted",_)=>Ok(()),
        ("hostile",Backend::Qemu{qualification_identity:Some(_),..}|Backend::Firecracker{qualification_identity:Some(_),..})=>Ok(()),
        ("hostile",_)=>Err("hostile execution blocked: independently qualified VM backend and immutable images required; namespaces are trusted-only".into()),
        _=>Err("trust must be trusted or hostile".into()),
    }
}

/// The exact attempt a trigger decision is recorded against.
pub(super) struct Attempt<'a> {
    pub(super) organization: &'a str,
    pub(super) request: &'a PipelineRequest,
    pub(super) identity: &'a str,
    pub(super) config_identity: &'a str,
    pub(super) now_ms: u64,
}

// r[impl kiln.triggers.record]
/// Evaluate a request's source event against the plan's trigger filters.
/// `Ok(Some(..))` is the matched trigger and its reasons for the run record;
/// `Ok(None)` means no event (unchanged behaviour). An event no trigger admits
/// is recorded durably as a `skipped` attempt naming each excluding filter,
/// with no finance reservation and no process, and returned as `Err(record)`.
pub(super) fn trigger_gate(
    db: &Connection,
    attempt: &Attempt<'_>,
    plan: &crate::pipelines::CompiledPipeline,
    workspace: &Path,
) -> Result<Result<Option<Value>, Value>, String> {
    let Some(event) = &attempt.request.event else {
        return Ok(Ok(None));
    };
    match crate::pipelines::select_trigger(plan, event, workspace)? {
        kiln_ci_core::trigger_filter::Selection::Matched {
            index,
            event,
            reasons,
        } => Ok(Ok(Some(
            json!({"index":index,"event":event,"reasons":reasons}),
        ))),
        kiln_ci_core::trigger_filter::Selection::Excluded { exclusions } => {
            let request = attempt.request;
            let record = json!({"attempt_id":request.attempt_id,"pipeline":request.pipeline_id,"state":"skipped","excluded":exclusions});
            db.execute(
                "INSERT INTO hosted_execution VALUES(?1,?2,?3,?4,?5,?6,'','skipped',?7,?8)",
                params![
                    attempt.organization,
                    request.project,
                    request.attempt_id,
                    request.pipeline_id,
                    attempt.identity,
                    attempt.config_identity,
                    crate::sqlite_integer(attempt.now_ms)?,
                    record.to_string()
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(Err(record))
        }
    }
}

// r[impl kiln.hosted.execution]
