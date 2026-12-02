use std::os::unix::fs::{DirBuilderExt, MetadataExt};

struct PopulateOptions<'a> {
    openssl_exe: &'a std::path::Path,
    repo_abs: &'a std::path::Path,
    out_abs: &'a std::path::Path,
    project_id: &'a str,
    project_label: &'a str,
    reference: &'a str,
}

pub(crate) fn create_workspace(
    repo: &std::path::Path,
    out: &std::path::Path,
    project: Option<&str>,
    context: &crate::runtime::ProcessContext,
) -> Result<String, String> {
    super::checks::validate_path_text(repo, "--repo")?;
    super::checks::validate_path_text(out, "--out")?;
    if let Some(id) = project {
        super::checks::validate_project_id(id)?;
    }
    ensure_output_absent(out)?;

    let repo_abs = validate_repo_dir(repo)?;
    let reference = resolve_git_reference(&repo_abs)?;
    let (project_id, project_label) = resolve_project_identity(&repo_abs, project);
    let out_abs = resolve_new_output_path(out, context)?;
    let openssl_exe = context.find_executable_on_path("openssl").ok_or_else(|| {
        "openssl executable not found in PATH (required to generate local TLS cert/key); run inside 'nix develop path:$PWD' or install openssl".to_owned()
    })?;

    let mut dir_builder = std::fs::DirBuilder::new();
    dir_builder.mode(0o700);
    dir_builder.create(&out_abs).map_err(|error| {
        format!(
            "failed to create --out directory {}: {error}",
            out_abs.display()
        )
    })?;

    let options = PopulateOptions {
        openssl_exe: &openssl_exe,
        repo_abs: &repo_abs,
        out_abs: &out_abs,
        project_id: &project_id,
        project_label: &project_label,
        reference: &reference,
    };
    match populate_workspace(&options) {
        Ok(summary) => Ok(summary),
        Err(error) => {
            if let Err(cleanup_error) = std::fs::remove_dir_all(&out_abs) {
                return Err(format!(
                    "{error}; failed to remove partial workspace {}: {cleanup_error}",
                    out_abs.display()
                ));
            }
            Err(error)
        }
    }
}

fn ensure_output_absent(out: &std::path::Path) -> Result<(), String> {
    match std::fs::symlink_metadata(out) {
        Ok(_) => Err(format!(
            "--out path already exists; refusing to overwrite: {}",
            out.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "cannot inspect --out path {}: {error}",
            out.display()
        )),
    }
}

fn validate_repo_dir(repo: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let repo_meta = std::fs::metadata(repo)
        .map_err(|error| format!("--repo path is unavailable ({}): {error}", repo.display()))?;
    if !repo_meta.is_dir() {
        return Err(format!("--repo must be a directory: {}", repo.display()));
    }
    std::fs::canonicalize(repo)
        .map_err(|error| format!("--repo path canonicalization failed: {error}"))
}

fn resolve_project_identity(repo_abs: &std::path::Path, project: Option<&str>) -> (String, String) {
    let repo_name = repo_abs
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or(super::checks::DEFAULT_PROJECT_ID);
    let project_id = match project {
        Some(explicit) => explicit.to_owned(),
        None => super::checks::derive_project_id(repo_name),
    };
    let project_label = if project_id == super::checks::DEFAULT_PROJECT_ID {
        repo_name.to_owned()
    } else {
        project_id.clone()
    };
    (project_id, project_label)
}

fn populate_workspace(options: &PopulateOptions<'_>) -> Result<String, String> {
    let out_meta = std::fs::symlink_metadata(options.out_abs)
        .map_err(|error| format!("created output directory metadata unavailable: {error}"))?;
    let planned = super::blueprint::plan_workspace(&super::blueprint::WorkspacePlanInput {
        repo_path: options.repo_abs.to_path_buf(),
        out_dir: options.out_abs.to_path_buf(),
        project_id: options.project_id.to_owned(),
        project_label: options.project_label.to_owned(),
        reference: options.reference.to_owned(),
        owner_uid: out_meta.uid(),
        listen_port: super::blueprint::DEFAULT_LISTEN_PORT,
    })?;

    let mut state_builder = std::fs::DirBuilder::new();
    state_builder.mode(0o700);
    state_builder
        .create(options.out_abs.join("state"))
        .map_err(|error| format!("failed to create state directory: {error}"))?;

    kiln_web_service::profile::write_feed_token(&options.out_abs.join("operator.token"))
        .map_err(|error| format!("failed to create operator.token: {error}"))?;
    kiln_web_service::profile::write_feed_token(&options.out_abs.join("worker.token"))
        .map_err(|error| format!("failed to create worker.token: {error}"))?;

    super::tls::generate_local_certificate(
        options.openssl_exe,
        options.out_abs,
        &options.out_abs.join("cert.pem"),
        &options.out_abs.join("key.pem"),
    )?;

    super::tls::write_new_file(
        &options.out_abs.join("kiln.json"),
        planned.kiln_json.as_bytes(),
        0o600,
    )?;
    super::tls::write_new_file(
        &options.out_abs.join("service.json"),
        planned.service_json.as_bytes(),
        0o600,
    )?;
    super::tls::write_new_file(
        &options.out_abs.join("access.json"),
        planned.access_json.as_bytes(),
        0o600,
    )?;
    super::tls::write_new_file(
        &options.out_abs.join("sources.json"),
        planned.sources_json.as_bytes(),
        0o600,
    )?;
    super::tls::write_new_file(
        &options.out_abs.join("START_HERE.txt"),
        planned.start_here_txt.as_bytes(),
        0o644,
    )?;

    Ok(planned.summary_text)
}

fn resolve_git_reference(repo_abs: &std::path::Path) -> Result<String, String> {
    let repository = git2::Repository::open_ext(
        repo_abs,
        git2::RepositoryOpenFlags::NO_SEARCH,
        std::iter::empty::<&std::path::Path>(),
    )
    .map_err(|_| {
        format!(
            "--repo is not a readable Git repository: {}",
            repo_abs.display()
        )
    })?;
    if let Ok(head) = repository.head()
        && let Ok(Some(target)) = head.symbolic_target()
        && super::checks::validate_reference(target).is_ok()
        && repository.revparse_single(target).is_ok()
    {
        return Ok(target.to_owned());
    }
    if repository.revparse_single("HEAD").is_ok() {
        return Ok("HEAD".to_owned());
    }
    Err(format!(
        "--repo has no commits yet (HEAD cannot be resolved): {}",
        repo_abs.display()
    ))
}

fn resolve_new_output_path(
    out: &std::path::Path,
    context: &crate::runtime::ProcessContext,
) -> Result<std::path::PathBuf, String> {
    let joined = if out.is_absolute() {
        out.to_path_buf()
    } else {
        context
            .current_dir()
            .map_err(|error| format!("cannot determine current directory: {error}"))?
            .join(out)
    };
    let name = joined
        .file_name()
        .filter(|name| {
            !name.is_empty()
                && *name != std::ffi::OsStr::new(".")
                && *name != std::ffi::OsStr::new("..")
        })
        .ok_or_else(|| format!("--out path must end in a directory name: {}", out.display()))?
        .to_os_string();
    let parent = joined
        .parent()
        .ok_or_else(|| format!("--out path must have a parent directory: {}", out.display()))?;
    if !parent.exists() {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "failed to create parent directory for --out ({}): {error}",
                parent.display()
            )
        })?;
    }
    let parent_abs = std::fs::canonicalize(parent).map_err(|error| {
        format!(
            "cannot resolve parent directory for --out ({}): {error}",
            parent.display()
        )
    })?;
    let candidate = parent_abs.join(name);
    if std::fs::symlink_metadata(&candidate).is_ok() {
        return Err(format!(
            "--out path already exists; refusing to overwrite: {}",
            candidate.display()
        ));
    }
    Ok(candidate)
}
