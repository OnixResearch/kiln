//! Slurm job cancellation and detail inspection for [`super::service::SlurmClusterBridge`].

impl super::service::SlurmClusterBridge {
    /// Cancel a Slurm job by Kiln BLAKE3 `correlation_id` or numeric Slurm job ID.
    ///
    /// # Errors
    /// Returns [`super::fault::SlurmError::NotConfigured`],
    /// [`super::fault::SlurmError::InvalidInput`],
    /// [`super::fault::SlurmError::NotFound`], or
    /// [`super::fault::SlurmError::Unavailable`].
    pub fn cancel_job(
        &self,
        id_or_correlation: &str,
        reason: Option<&str>,
        actor: &str,
    ) -> Result<kiln_fleet_core::wire_types::SlurmJobSummaryDto, super::fault::SlurmError> {
        let cfg = self.require_enabled()?;
        validate_cancel_reason(reason)?;
        let normalized = id_or_correlation.trim();
        if normalized.is_empty() {
            return Err(super::fault::SlurmError::InvalidInput {
                code: "slurm_job_id_invalid",
                message: "slurm job identifier must not be empty".to_owned(),
            });
        }
        let (job_id, mut summary) = self.resolve_cancel_target(cfg, normalized)?;
        self.invoke_scancel(cfg, &job_id)?;

        if let Ok(mut guard) = self.tracked_jobs.lock()
            && let Some(entry) = guard.get_mut(&summary.correlation_id)
        {
            entry.cancelled = true;
        }
        summary.state = "CANCELLED".to_owned();
        summary.phase = "cancelled".to_owned();
        self.cache.invalidate();

        crate::log::info(
            "slurm.job_cancelled",
            serde_json::json!({
                "actor": actor,
                "cluster": cfg.cluster,
                "correlation_id": summary.correlation_id,
                "external_ref": summary.external_ref,
                "reason": reason,
            }),
        );
        Ok(summary)
    }

    fn resolve_cancel_target(
        &self,
        cfg: &crate::config::SlurmFleetConfig,
        normalized: &str,
    ) -> Result<(String, kiln_fleet_core::wire_types::SlurmJobSummaryDto), super::fault::SlurmError>
    {
        if let Some(tracked) = self.find_tracked_job(normalized) {
            return Ok((tracked.job_id.clone(), tracked.to_summary()));
        }
        if let Some(numeric) = super::codec::rules::extract_numeric_job_id(normalized) {
            let summary = kiln_fleet_core::wire_types::SlurmJobSummaryDto {
                correlation_id: super::codec::deterministic_observed_correlation_id(numeric),
                external_ref: format!("slurm:{numeric}"),
                name: format!("slurm-{numeric}"),
                partition: cfg.default_partition.clone(),
                state: "CANCELLED".to_owned(),
                phase: "cancelled".to_owned(),
                cpus: 0,
                memory_mb: 0,
                gpus: 0,
                tenant: None,
                work_id: None,
                elapsed_secs: None,
                time_limit_minutes: None,
                node_list: None,
                exit_code: None,
                reason: None,
            };
            return Ok((numeric.to_owned(), summary));
        }
        Err(super::fault::SlurmError::NotFound {
            message: format!("no tracked or numeric slurm job matches `{normalized}`"),
        })
    }

    fn invoke_scancel(
        &self,
        cfg: &crate::config::SlurmFleetConfig,
        job_id: &str,
    ) -> Result<(), super::fault::SlurmError> {
        let args = vec![job_id.to_owned()];
        let output = self
            .runner
            .run(&cfg.scancel, &args, &cfg.work_dir, None)
            .map_err(|err| super::fault::SlurmError::Unavailable {
                code: "slurm_scancel_failed",
                message: format!("scancel execution failed: {err}"),
            })?;
        if !output.succeeded() {
            return Err(super::fault::SlurmError::Unavailable {
                code: "slurm_scancel_rejected",
                message: format!(
                    "scancel exited with {:?}: {}",
                    output.exit_code,
                    super::codec::rules::first_line_sanitized(&output.stderr)
                ),
            });
        }
        Ok(())
    }

    /// Inspect one Slurm job by Kiln `correlation_id` or numeric Slurm job ID,
    /// returning bounded `stdout_tail` / `stderr_tail` (`<= 16 KiB`) when log
    /// files exist strictly under `cfg.work_dir`.
    ///
    /// # Errors
    /// Returns [`super::fault::SlurmError::NotConfigured`],
    /// [`super::fault::SlurmError::InvalidInput`], or
    /// [`super::fault::SlurmError::NotFound`].
    pub fn job_detail(
        &self,
        id_or_correlation: &str,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::wire_types::SlurmJobDetailDto, super::fault::SlurmError> {
        let cfg = self.require_enabled()?;
        let normalized = super::codec::rules::validate_slurm_job_lookup_id(id_or_correlation)?;
        let tracked = self.find_tracked_job(normalized);
        let status = self.status(now_ms);
        let live_job = status.jobs.into_iter().find(|job| {
            job.correlation_id == normalized
                || job.external_ref == normalized
                || job.external_ref.strip_prefix("slurm:") == Some(normalized)
        });
        let job = match (live_job, &tracked) {
            (Some(live), _) => live,
            (None, Some(meta)) => meta.to_summary(),
            (None, None) => {
                return Err(super::fault::SlurmError::NotFound {
                    message: format!("slurm job `{normalized}` was not found"),
                });
            }
        };
        let (stdout_tail, stderr_tail) =
            read_job_log_tails(&cfg.work_dir, tracked.as_ref(), &job.correlation_id);
        Ok(kiln_fleet_core::wire_types::SlurmJobDetailDto {
            job,
            stdout_tail,
            stderr_tail,
        })
    }
}

fn validate_cancel_reason(reason: Option<&str>) -> Result<(), super::fault::SlurmError> {
    if let Some(reason_text) = reason
        && (reason_text.len() > super::fault::MAX_SLURM_CANCEL_REASON_BYTES
            || reason_text.chars().any(char::is_control))
    {
        return Err(super::fault::SlurmError::InvalidInput {
            code: "slurm_cancel_reason_invalid",
            message: format!(
                "cancel reason must be at most {} bytes without control characters",
                super::fault::MAX_SLURM_CANCEL_REASON_BYTES
            ),
        });
    }
    Ok(())
}

fn read_job_log_tails(
    work_dir: &std::path::Path,
    tracked: Option<&super::proc::TrackedSlurmJob>,
    correlation_id: &str,
) -> (Option<String>, Option<String>) {
    let limit = super::fault::SLURM_LOG_TAIL_MAX_BYTES;
    match tracked {
        Some(meta) => (
            super::codec::files::read_bounded_tail_under(work_dir, &meta.stdout_path, limit),
            super::codec::files::read_bounded_tail_under(work_dir, &meta.stderr_path, limit),
        ),
        None if super::codec::rules::is_blake3_hex_id(correlation_id) => {
            let stdout_path = work_dir.join(format!("kiln-{correlation_id}.out"));
            let stderr_path = work_dir.join(format!("kiln-{correlation_id}.err"));
            (
                super::codec::files::read_bounded_tail_under(work_dir, &stdout_path, limit),
                super::codec::files::read_bounded_tail_under(work_dir, &stderr_path, limit),
            )
        }
        None => (None, None),
    }
}
