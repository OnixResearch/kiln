#[derive(Clone, Debug)]
pub struct SourceContext {
    pub provider: String,
    pub repository: String,
    pub revision: String,
}

impl SourceContext {
    /// Construct a source context from an explicit environment lookup function.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let read = |key| lookup(key).ok_or_else(|| "worker source context missing".to_owned());
        Ok(Self {
            provider: read("LATTICE_SOURCE_PROVIDER")?,
            repository: read("LATTICE_SOURCE_REPOSITORY")?,
            revision: read("LATTICE_SOURCE_REVISION")?,
        })
    }

    /// Construct a source context from an injected process environment capability.
    pub fn from_env(env: &crate::host::ProcessEnv) -> Result<Self, String> {
        Self::from_lookup(|key| env.var(key))
    }

    /// Construct a source context from the installed composition-root environment.
    pub fn from_environment() -> Result<Self, String> {
        Self::from_lookup(crate::host::env_var)
    }
}

// r[impl kiln.monorepo.dispatch]
/// Working directory for a scoped project's jobs: `checkout/root`, resolved
/// through symlinks and required to stay inside the exact checkout. An empty
/// or absent root is the checkout itself.
pub(crate) fn project_directory(
    checkout: &std::path::Path,
    root: Option<&str>,
) -> Result<std::path::PathBuf, String> {
    let Some(root) = root.filter(|root| !root.is_empty()) else {
        return Ok(checkout.to_path_buf());
    };
    if !kiln_ci_core::paths::canonical(root) {
        return Err(super::PROJECT_ROOT_ESCAPES_CHECKOUT.into());
    }
    let checkout = std::fs::canonicalize(checkout).map_err(|_| "worker checkout unavailable")?;
    let directory = match std::fs::canonicalize(checkout.join(root)) {
        Ok(directory) => directory,
        Err(_) => return Err(super::PROJECT_ROOT_MISSING.into()),
    };
    if !directory.starts_with(&checkout) {
        return Err(super::PROJECT_ROOT_ESCAPES_CHECKOUT.into());
    }
    if !directory.is_dir() {
        return Err(super::PROJECT_ROOT_MISSING.into());
    }
    Ok(directory)
}

fn fetch_synthetic_snapshot(
    profile: &super::model::WorkerProfile,
    context: &SourceContext,
) -> Result<crate::snapshot::SyntheticRepository, String> {
    let service = crate::jobrunner::rpc::ServiceClient::new(profile)?;
    let authorization = service.authorization_for(
        &format!("project:{}", profile.project_id),
        crate::auth::capability::WorkerAbility::SnapshotRead,
    )?;
    let response = service
        .client
        .get(format!(
            "{}/api/snapshots/{}/{}",
            service.origin, profile.project_id, context.revision
        ))
        .header(reqwest::header::AUTHORIZATION, authorization)
        .send()
        .map_err(|_| "worker snapshot download failed")?;
    let record: crate::snapshot::SnapshotRecord =
        serde_json::from_value(service.response(response)?)
            .map_err(|_| "worker snapshot response invalid")?;
    if record.manifest.project_id != profile.project_id
        || record.manifest.identity()? != record.provenance.manifest_id
        || record.manifest.base_revision != record.provenance.base_revision
        || record.provenance.synthetic_revision != context.revision
    {
        return Err("worker snapshot provenance mismatch".into());
    }
    let synthetic = crate::snapshot::reconstruct(
        &profile.repository_path,
        &record.manifest,
        &profile.snapshot_limits,
    )?;
    if synthetic.revision != context.revision {
        return Err("worker snapshot revision mismatch".into());
    }
    Ok(synthetic)
}

// r[impl kiln.web.remote_workers.source]
// r[impl kiln.web.remote_workers.source.scenario.clone]
pub(crate) fn prepare(
    profile: &super::model::WorkerProfile,
    context: &SourceContext,
) -> Result<super::PreparedSource, String> {
    profile.admit()?;
    if context.provider != "git"
        || context.repository != profile.source_repository
        || !super::hex(&context.revision, 20)
        || context.revision.bytes().all(|b| b == b'0')
    {
        return Err("worker source context invalid".into());
    }
    // Reject aliased backing paths without equating their local identity to the controller.
    crate::worker::files::directory(&profile.repository_path)?;
    crate::worker::files::owned_directory(&profile.work_root)?;
    let local = git2::Repository::open(&profile.repository_path)
        .map_err(|_| "worker repository unavailable")?;
    let oid = git2::Oid::from_str(&context.revision).map_err(|_| "worker commit invalid")?;
    let synthetic = if local.find_commit(oid).is_ok() {
        None
    } else {
        Some(fetch_synthetic_snapshot(profile, context)?)
    };
    let backing = synthetic
        .as_ref()
        .map(|s| s.repository_path.clone())
        .unwrap_or_else(|| profile.repository_path.clone());
    let root = tempfile::Builder::new()
        .prefix("kiln-web-job-")
        .tempdir_in(&profile.work_root)
        .map_err(|_| "worker isolation directory failed")?;
    let checkout = root.path().join("checkout");
    let resolution = super::materialize_exact(
        &backing,
        &context.revision,
        &profile.snapshot_limits,
        &checkout,
    )?;
    Ok(super::PreparedSource {
        _root: root,
        checkout,
        resolution,
    })
}
