//! Slurm batch job submission workflow for [`super::service::SlurmClusterBridge`].

struct SubmittedPaths {
    correlation_id: String,
    job_name: String,
    stdout_path: std::path::PathBuf,
    stderr_path: std::path::PathBuf,
}

impl super::service::SlurmClusterBridge {
    /// Validate bounds and submit one bounded Slurm batch job via `sbatch --parsable`.
    ///
    /// # Errors
    /// Returns [`super::fault::SlurmError::NotConfigured`] if Slurm is absent/disabled,
    /// [`super::fault::SlurmError::InvalidInput`] on resource/command validation failures,
    /// [`super::fault::SlurmError::Conflict`] if `max_in_flight` is reached, or
    /// [`super::fault::SlurmError::Unavailable`] if `sbatch` fails.
    pub fn submit_job(
        &self,
        req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
        actor: &str,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::wire_types::SlurmJobSummaryDto, super::fault::SlurmError> {
        let cfg = self.require_enabled()?;
        super::codec::validate_submit_request(cfg, req)?;

        let _submit_guard =
            self.submit_lock
                .lock()
                .map_err(|_| super::fault::SlurmError::Unavailable {
                    code: "slurm_submit_lock_poisoned",
                    message: "slurm submission lock is poisoned".to_owned(),
                })?;

        let current_status = self.status(now_ms);
        if let Some(status_error) = current_status.error {
            return Err(super::fault::SlurmError::Unavailable {
                code: "slurm_squeue_unavailable",
                message: format!(
                    "refusing sbatch on cluster '{}' while slurm status/squeue is unavailable: {status_error}",
                    cfg.cluster
                ),
            });
        }
        if current_status.active_jobs >= cfg.max_in_flight {
            return Err(super::fault::SlurmError::Conflict {
                code: "slurm_max_in_flight",
                message: format!(
                    "slurm cluster '{}' already has {} active jobs (limit {})",
                    cfg.cluster, current_status.active_jobs, cfg.max_in_flight
                ),
            });
        }

        let paths = self.prepare_submit_paths(cfg, req, actor, now_ms);
        let job_id = self.invoke_sbatch(cfg, req, &paths)?;
        let external_ref = format!("slurm:{job_id}");
        let canonical_repo = req
            .repository
            .as_deref()
            .and_then(|raw| crate::projects::validate_repo_name(raw).ok());
        let tracked = build_tracked_job(
            req,
            paths,
            (job_id, external_ref.clone()),
            canonical_repo.clone(),
            (actor, now_ms),
        );
        let correlation_id = tracked.correlation_id.clone();
        let summary = tracked.to_summary();
        self.record_tracked_job(tracked);
        self.cache.invalidate();

        log_job_submitted(
            cfg,
            req,
            actor,
            (&correlation_id, &external_ref, canonical_repo.as_deref()),
        );
        Ok(summary)
    }

    fn prepare_submit_paths(
        &self,
        cfg: &crate::config::SlurmFleetConfig,
        req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
        actor: &str,
        now_ms: u64,
    ) -> SubmittedPaths {
        let seq = self
            .submit_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let correlation_id =
            super::codec::spec::deterministic_submit_correlation_id(cfg, req, actor, now_ms, seq);
        let short_id = correlation_id.get(..12).unwrap_or("000000000000");
        let job_name = req
            .job_label
            .clone()
            .unwrap_or_else(|| format!("kiln-{short_id}"));
        let stdout_path = cfg.work_dir.join(format!("kiln-{correlation_id}.out"));
        let stderr_path = cfg.work_dir.join(format!("kiln-{correlation_id}.err"));
        SubmittedPaths {
            correlation_id,
            job_name,
            stdout_path,
            stderr_path,
        }
    }

    fn invoke_sbatch(
        &self,
        cfg: &crate::config::SlurmFleetConfig,
        req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
        paths: &SubmittedPaths,
    ) -> Result<String, super::fault::SlurmError> {
        let args = super::codec::build_sbatch_args(super::codec::SbatchArgsInput {
            cfg,
            req,
            job_name: &paths.job_name,
            stdout_path: &paths.stdout_path,
            stderr_path: &paths.stderr_path,
            correlation_id: &paths.correlation_id,
        })?;
        let script = super::codec::spec::build_batch_script(&req.command);
        let output = self
            .runner
            .run(&cfg.sbatch, &args, &cfg.work_dir, Some(script.as_bytes()))
            .map_err(|err| super::fault::SlurmError::Unavailable {
                code: "slurm_sbatch_failed",
                message: format!("sbatch execution failed: {err}"),
            })?;
        if !output.succeeded() {
            return Err(super::fault::SlurmError::Unavailable {
                code: "slurm_sbatch_rejected",
                message: format!(
                    "sbatch exited with {:?}: {}",
                    output.exit_code,
                    super::codec::rules::first_line_sanitized(&output.stderr)
                ),
            });
        }
        super::codec::spec::parse_sbatch_parsable_job_id(&output.stdout).ok_or_else(|| {
            super::fault::SlurmError::Unavailable {
                code: "slurm_sbatch_malformed",
                message: format!(
                    "sbatch returned an unexpected job id: {}",
                    super::codec::rules::first_line_sanitized(&output.stdout)
                ),
            }
        })
    }
}

fn build_tracked_job(
    req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
    paths: SubmittedPaths,
    ids: (String, String),
    canonical_repo: Option<String>,
    audit: (&str, u64),
) -> super::proc::TrackedSlurmJob {
    let (job_id, external_ref) = ids;
    let (actor, now_ms) = audit;
    super::proc::TrackedSlurmJob {
        correlation_id: paths.correlation_id,
        job_id,
        external_ref,
        name: paths.job_name,
        partition: req.partition.clone(),
        cpus: req.cpus,
        memory_mb: req.memory_mb,
        gpus: req.gpus,
        time_limit_minutes: req.time_limit_minutes,
        tenant: req.tenant.as_ref().map(|t| t.as_str().to_owned()),
        work_id: req.work_id.as_ref().map(|w| w.as_str().to_owned()),
        depends_on_job_ids: req.depends_on_job_ids.clone(),
        working_dir: req.working_dir.as_deref().map(std::path::PathBuf::from),
        repository: canonical_repo,
        change_id: req.change_id.clone(),
        submitted_by: actor.to_owned(),
        submitted_ms: now_ms,
        stdout_path: paths.stdout_path,
        stderr_path: paths.stderr_path,
        cancelled: false,
    }
}

fn log_job_submitted(
    cfg: &crate::config::SlurmFleetConfig,
    req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
    actor: &str,
    ids: (&str, &str, Option<&str>),
) {
    let (correlation_id, external_ref, canonical_repo) = ids;
    crate::log::info(
        "slurm.job_submitted",
        serde_json::json!({
            "actor": actor,
            "cluster": cfg.cluster,
            "correlation_id": correlation_id,
            "external_ref": external_ref,
            "partition": req.partition,
            "cpus": req.cpus,
            "memory_mb": req.memory_mb,
            "gpus": req.gpus,
            "depends_on_job_ids": req.depends_on_job_ids,
            "working_dir": req.working_dir,
            "repository": canonical_repo,
            "change_id": req.change_id,
        }),
    );
}
