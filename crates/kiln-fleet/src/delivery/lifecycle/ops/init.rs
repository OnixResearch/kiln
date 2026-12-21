//! Scaffolding operations for creating new Cairn change directories.

/// Scaffold a new Cairn change under `<checkout>/.cairn/changes/<change_id>/`.
///
/// Uses `cairn_executable` (`cairn scaffold change ...`) when configured, or
/// deterministic native scaffolding otherwise.
///
/// # Errors
/// Returns `Invalid` for bad inputs, `Conflict` if the change already exists,
/// or `Internal` on filesystem / subprocess failures.
pub fn create_change(
    project: &crate::projects::ProjectRecord,
    raw_change_id: &str,
    raw_request: &str,
    raw_domain: Option<&str>,
    cairn_executable: Option<&std::path::Path>,
) -> Result<super::super::model::CairnChangeSummary, super::super::model::CairnError> {
    let change_id = super::super::guards::validate_change_id(raw_change_id)
        .map_err(|msg| super::super::model::CairnError::invalid("cairn_change_id_invalid", msg))?;
    let request = super::super::guards::validate_change_request(raw_request)
        .map_err(|msg| super::super::model::CairnError::invalid("cairn_request_invalid", msg))?;
    let domain = super::super::guards::validate_domain(raw_domain)
        .map_err(|msg| super::super::model::CairnError::invalid("cairn_domain_invalid", msg))?;
    let checkout = super::super::storage::fsops::require_checkout(project)?;

    let change_dir = checkout.join(".cairn").join("changes").join(&change_id);
    if std::fs::symlink_metadata(&change_dir).is_ok() {
        return Err(super::super::model::CairnError::conflict(
            "cairn_change_exists",
            format!("cairn change `{change_id}` already exists"),
        ));
    }

    let scaffold = ScaffoldSpec {
        checkout,
        change_dir: &change_dir,
        change_id: &change_id,
        request: &request,
        domain: domain.as_deref(),
    };
    if let Some(cairn_bin) = cairn_executable {
        scaffold_with_cli(cairn_bin, &scaffold)?;
    } else {
        scaffold_native(&scaffold)?;
    }

    let (summary, _) = super::super::storage::loader::read_change_dir(
        &project.repository,
        &change_id,
        &change_dir,
        false,
    )?;
    Ok(summary)
}

struct ScaffoldSpec<'a> {
    checkout: &'a std::path::Path,
    change_dir: &'a std::path::Path,
    change_id: &'a str,
    request: &'a str,
    domain: Option<&'a str>,
}

fn scaffold_with_cli(
    cairn_bin: &std::path::Path,
    spec: &ScaffoldSpec<'_>,
) -> Result<(), super::super::model::CairnError> {
    let mut child = crate::exec::Child::new(
        cairn_bin,
        spec.checkout,
        super::super::model::CAIRN_EXEC_TIMEOUT_MS,
        super::super::model::CAIRN_EXEC_MAX_OUTPUT_BYTES,
    )
    .arg("scaffold")
    .arg("change")
    .arg(spec.change_id)
    .arg("--request")
    .arg(spec.request);
    if let Some(domain_val) = spec.domain {
        child = child.arg("--domain").arg(domain_val);
    }
    child = child.arg("--root").arg(spec.checkout).arg("--execute");
    if let Some(path_env) = crate::runtime::env_var_os("PATH") {
        child = child.env("PATH", path_env);
    }
    if let Some(home_env) = crate::runtime::env_var_os("HOME") {
        child = child.env("HOME", home_env);
    }
    child
        .run()
        .and_then(|out| out.require_success())
        .map(|_| ())
        .map_err(|err| super::super::model::CairnError::internal("cairn_scaffold_failed", err))?;

    if !super::super::storage::fsops::is_plain_dir(spec.change_dir) {
        return Err(super::super::model::CairnError::internal(
            "cairn_scaffold_failed",
            "cairn scaffold change did not create the change directory",
        ));
    }
    for filename in ["proposal.md", "design.md", "tasks.md"] {
        let file_path = spec.change_dir.join(filename);
        if std::fs::symlink_metadata(&file_path).is_err() {
            super::super::storage::disk::write_file_atomic(&file_path, b"")?;
        }
    }
    Ok(())
}

fn scaffold_native(spec: &ScaffoldSpec<'_>) -> Result<(), super::super::model::CairnError> {
    let domain_slug = spec.domain.map_or_else(
        || super::super::markdown::canonical_lifecycle_segment(spec.change_id),
        super::super::markdown::canonical_lifecycle_segment,
    );
    let req_id = super::super::markdown::native_requirement_id(spec.change_id, spec.domain);
    let spec_topic_dir = spec.change_dir.join("specs").join(&domain_slug);
    std::fs::create_dir_all(&spec_topic_dir).map_err(|err| {
        super::super::storage::disk::map_io_write_error(
            "cairn_write_failed",
            format!("cannot create `{}`", spec_topic_dir.display()),
            &err,
        )
    })?;
    let proposal =
        super::super::markdown::render_native_proposal(spec.change_id, spec.request, spec.domain);
    let design = super::super::markdown::render_native_design(spec.change_id, &req_id);
    let tasks = super::super::markdown::render_native_tasks(spec.change_id, &req_id);
    let delta_spec = super::super::markdown::render_native_spec(
        spec.change_id,
        spec.request,
        &domain_slug,
        &req_id,
    );
    let metadata = super::super::markdown::render_native_metadata();

    super::super::storage::disk::write_file_atomic(
        &spec.change_dir.join("proposal.md"),
        proposal.as_bytes(),
    )?;
    super::super::storage::disk::write_file_atomic(
        &spec.change_dir.join("design.md"),
        design.as_bytes(),
    )?;
    super::super::storage::disk::write_file_atomic(
        &spec.change_dir.join("tasks.md"),
        tasks.as_bytes(),
    )?;
    super::super::storage::disk::write_file_atomic(
        &spec_topic_dir.join("spec.md"),
        delta_spec.as_bytes(),
    )?;
    super::super::storage::disk::write_file_atomic(
        &spec.change_dir.join("metadata.json"),
        metadata.as_bytes(),
    )
}
