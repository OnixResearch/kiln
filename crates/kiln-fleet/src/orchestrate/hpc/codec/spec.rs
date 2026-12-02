//! Pure `sbatch` argument construction, batch script quoting, and submission IDs.

/// Typed input bundle for [`build_sbatch_args`].
#[derive(Clone, Copy, Debug)]
pub struct SbatchArgsInput<'a> {
    pub cfg: &'a crate::config::SlurmFleetConfig,
    pub req: &'a kiln_fleet_core::wire_types::SlurmSubmitRequest,
    pub job_name: &'a str,
    pub stdout_path: &'a std::path::Path,
    pub stderr_path: &'a std::path::Path,
    pub correlation_id: &'a str,
}

/// Pure builder for `sbatch` CLI arguments, enforcing
/// [`super::rules::validate_submit_request`] before emitting
/// `--dependency=afterok:...` and `--chdir=...`.
///
/// # Errors
/// Returns [`super::super::fault::SlurmError::InvalidInput`] if any request field violates bounds.
pub fn build_sbatch_args(
    input: SbatchArgsInput<'_>,
) -> Result<Vec<String>, super::super::fault::SlurmError> {
    let SbatchArgsInput {
        cfg,
        req,
        job_name,
        stdout_path,
        stderr_path,
        correlation_id,
    } = input;
    super::rules::validate_submit_request(cfg, req)?;
    let mut args = vec![
        "--parsable".to_owned(),
        "--job-name".to_owned(),
        job_name.to_owned(),
        "--partition".to_owned(),
        req.partition.clone(),
        "--cpus-per-task".to_owned(),
        req.cpus.to_string(),
        "--mem".to_owned(),
        format!("{}M", req.memory_mb),
        "--time".to_owned(),
        super::units::format_slurm_minutes(req.time_limit_minutes),
        "--output".to_owned(),
        stdout_path.to_string_lossy().into_owned(),
        "--error".to_owned(),
        stderr_path.to_string_lossy().into_owned(),
        "--comment".to_owned(),
        format!("kiln:{correlation_id}"),
    ];
    if req.gpus > 0 {
        let prefix = cfg.gres_gpu_prefix.as_deref().unwrap_or("gpu");
        args.push(format!("--gres={prefix}:{}", req.gpus));
    }
    if let Some(account) = &cfg.account {
        args.push("--account".to_owned());
        args.push(account.clone());
    }
    if let Some(qos) = &cfg.qos {
        args.push("--qos".to_owned());
        args.push(qos.clone());
    }
    if !req.depends_on_job_ids.is_empty() {
        args.push(format!(
            "--dependency=afterok:{}",
            req.depends_on_job_ids.join(":")
        ));
    }
    if let Some(working_dir) = &req.working_dir {
        args.push(format!("--chdir={working_dir}"));
    }
    Ok(args)
}

pub(in super::super) fn deterministic_submit_correlation_id(
    cfg: &crate::config::SlurmFleetConfig,
    req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
    actor: &str,
    now_ms: u64,
    seq: u64,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.slurm.submit.v1\0");
    hasher.update(cfg.cluster.as_bytes());
    hasher.update(b"\0");
    hasher.update(req.partition.as_bytes());
    hasher.update(b"\0");
    hasher.update(actor.as_bytes());
    hasher.update(&now_ms.to_be_bytes());
    hasher.update(&seq.to_be_bytes());
    hasher.update(&req.cpus.to_be_bytes());
    hasher.update(&req.memory_mb.to_be_bytes());
    hasher.update(&req.gpus.to_be_bytes());
    hasher.update(&req.time_limit_minutes.to_be_bytes());
    hash_optional_submit_fields(&mut hasher, req);
    for arg in &req.command {
        hasher.update(b"\0");
        hasher.update(arg.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

fn hash_optional_submit_fields(
    hasher: &mut blake3::Hasher,
    req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
) {
    if let Some(work_id) = &req.work_id {
        hasher.update(work_id.as_str().as_bytes());
    }
    hasher.update(b"\0");
    if let Some(tenant) = &req.tenant {
        hasher.update(tenant.as_str().as_bytes());
    }
    hasher.update(b"\0");
    if let Some(label) = &req.job_label {
        hasher.update(label.as_bytes());
    }
    for dep in &req.depends_on_job_ids {
        hasher.update(b"\0dep:");
        hasher.update(dep.as_bytes());
    }
    if let Some(dir) = &req.working_dir {
        hasher.update(b"\0chdir:");
        hasher.update(dir.as_bytes());
    }
    if let Some(repo) = &req.repository {
        hasher.update(b"\0repo:");
        hasher.update(repo.to_ascii_lowercase().as_bytes());
    }
    if let Some(change_id) = &req.change_id {
        hasher.update(b"\0change:");
        hasher.update(change_id.as_bytes());
    }
}

pub(in super::super) fn build_batch_script(command: &[String]) -> String {
    let quoted: Vec<String> = command.iter().map(|arg| posix_quote(arg)).collect();
    format!("#!/bin/sh\nset -eu\nexec {}\n", quoted.join(" "))
}

fn posix_quote(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len().saturating_add(2));
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

pub(in super::super) fn parse_sbatch_parsable_job_id(stdout: &str) -> Option<String> {
    let first_line = stdout.lines().find(|line| !line.trim().is_empty())?.trim();
    let id = first_line.split(';').next()?.trim();
    super::rules::extract_numeric_job_id(id).map(str::to_owned)
}
