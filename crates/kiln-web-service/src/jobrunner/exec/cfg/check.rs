struct StepTotals<'a> {
    artifacts: usize,
    artifact_names: std::collections::BTreeSet<&'a str>,
    reports: usize,
    report_names: std::collections::BTreeSet<(String, std::path::PathBuf)>,
}

fn environment_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    !name.is_empty()
        && name.len() <= 256
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i != 0 && b.is_ascii_digit()))
        && !["LATTICE_", "GIT_", "KILN_", "SECRETSPEC_"]
            .iter()
            .any(|prefix| upper.starts_with(prefix))
        && !["TOKEN", "SECRET", "PASSWORD", "CREDENTIAL"]
            .iter()
            .any(|part| upper.contains(part))
}

fn has_clean_absolute_path(path: &std::path::Path) -> bool {
    path.is_absolute()
        && !path.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
}

impl super::model::WorkerProfile {
    // r[impl kiln.web.remote_workers.source]
    // r[impl kiln.web.remote_workers.source.scenario.denied]
    pub fn admit(&self) -> Result<(), String> {
        self.validate_origin_and_paths()?;
        self.validate_limits()?;
        self.validate_slice_and_fleet_config()?;
        if let Some(policy) = &self.execution {
            policy.admit()?;
        }
        if let Some(heartbeat) = &self.heartbeat {
            heartbeat.admit()?;
        }
        self.validate_steps()
    }

    fn validate_slice_and_fleet_config(&self) -> Result<(), String> {
        if let Some(concurrency) = self.max_step_concurrency
            && (concurrency == 0 || concurrency > super::model::MAX_STEP_CONCURRENCY)
        {
            return Err("worker step concurrency outside admitted bounds".into());
        }
        if let Some(base_rev) = &self.base_revision
            && (!super::hex(base_rev, 20) || base_rev.bytes().all(|b| b == b'0'))
        {
            return Err("worker base revision invalid".into());
        }
        if self.changed_paths.len() > kiln_build_graph::MAX_SLICE_CHANGED_PATHS {
            return Err("worker changed paths exceed bound".into());
        }
        if self.changed_paths.iter().map(String::len).sum::<usize>()
            > kiln_build_graph::MAX_SLICE_CHANGED_PATH_BYTES
        {
            return Err("worker changed path bytes exceed bound".into());
        }
        if let Some(state_dir) = &self.state_dir
            && (!has_clean_absolute_path(state_dir) || state_dir.starts_with(&self.repository_path))
        {
            return Err("worker state directory outside admitted bounds".into());
        }
        if let Some(fleet_origin) = &self.fleet_origin {
            let url = reqwest::Url::parse(fleet_origin)
                .map_err(|_| "worker fleet origin invalid".to_owned())?;
            let is_https = url.scheme() == "https";
            let is_loopback_http = url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "::1"));
            if (!is_https && !is_loopback_http)
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
                || fleet_origin.ends_with('/')
            {
                return Err("worker fleet origin outside admitted bounds".into());
            }
        }
        Ok(())
    }

    fn validate_origin_and_paths(&self) -> Result<(), String> {
        let url = reqwest::Url::parse(&self.service_origin).map_err(|_| "worker origin invalid")?;
        let absolute = [
            &self.repository_path,
            &self.token_file,
            &self.tls_ca_path,
            &self.work_root,
        ];
        if self.schema != "kiln.web-worker.v2"
            || !super::component(&self.project_id)
            || !super::hex(&self.source_repository, 32)
            || absolute.iter().any(|path| !has_clean_absolute_path(path))
            || url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || self.service_origin.ends_with('/')
            || self.token_file.starts_with(&self.repository_path)
            || self.token_file.starts_with(&self.work_root)
            || self.work_root.starts_with(&self.repository_path)
        {
            return Err("worker profile outside admitted bounds".into());
        }
        Ok(())
    }

    fn validate_limits(&self) -> Result<(), String> {
        let limits = &self.snapshot_limits;
        let timeouts = [
            self.command_timeout_ms,
            self.teardown_timeout_ms,
            self.poll_interval_ms,
            self.http_timeout_ms,
            self.lookup_timeout_ms,
        ];
        if limits.max_entries == 0
            || limits.max_entries > super::model::MAX_DECLARATIONS * super::model::MAX_STEPS
            || limits.max_path_bytes == 0
            || limits.max_path_bytes > 4096
            || limits.max_file_bytes == 0
            || limits.max_file_bytes > limits.max_total_bytes
            || limits.max_total_bytes == 0
            || limits.max_total_bytes > super::model::MAX_SNAPSHOT_BYTES
            || timeouts
                .iter()
                .any(|value| *value == 0 || *value > super::model::MAX_TIMEOUT_MS)
            || self.maximum_output_bytes == 0
            || self.maximum_output_bytes > super::model::MAX_OUTPUT_BYTES
            || self.maximum_response_bytes == 0
            || self.maximum_response_bytes > super::MAX_PROFILE_BYTES
            || self.maximum_artifact_bytes == 0
            || self.maximum_artifact_bytes > super::model::MAX_ARTIFACT_BYTES
            || self.maximum_total_artifact_bytes < self.maximum_artifact_bytes
            || self.maximum_total_artifact_bytes > super::model::MAX_SNAPSHOT_BYTES
            || self.maximum_artifacts == 0
            || self.maximum_artifacts > super::model::MAX_DECLARATIONS
            || self.steps.is_empty()
            || self.steps.len() > super::model::MAX_STEPS
        {
            return Err("worker profile outside admitted bounds".into());
        }
        Ok(())
    }

    fn validate_steps(&self) -> Result<(), String> {
        let mut totals = StepTotals {
            artifacts: 0,
            artifact_names: std::collections::BTreeSet::new(),
            reports: 0,
            report_names: std::collections::BTreeSet::new(),
        };
        for step in &self.steps {
            self.validate_step(step, &mut totals)?;
        }
        if totals.artifacts > self.maximum_artifacts {
            return Err("worker artifact count exceeds bound".into());
        }
        Ok(())
    }

    fn validate_step<'a>(
        &self,
        step: &'a super::model::Step,
        totals: &mut StepTotals<'a>,
    ) -> Result<(), String> {
        if let Some(cache) = &step.cache {
            cache.admit()?;
        }
        totals.reports = totals
            .reports
            .checked_add(step.reports.len())
            .ok_or("report count overflow")?;
        if totals.reports > crate::reports::MAX_REPORTS {
            return Err("worker report count exceeds bound".into());
        }
        for report in &step.reports {
            if !crate::reports::safe_relative_path(&report.path)
                || !totals
                    .report_names
                    .insert((step.node_id.clone(), report.path.clone()))
            {
                return Err("worker report paths must be safe and unique per node".into());
            }
        }
        totals.artifacts = totals
            .artifacts
            .checked_add(step.artifacts.len())
            .ok_or("artifact count overflow")?;
        self.validate_step_fields(step)?;
        for path in &step.artifacts {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("worker artifact name invalid")?;
            if !super::component(name) || !totals.artifact_names.insert(name) {
                return Err("worker artifact names must be safe and unique".into());
            }
        }
        Ok(())
    }

    fn validate_step_fields(&self, step: &super::model::Step) -> Result<(), String> {
        if !super::component(&step.node_id)
            || !step.program.is_absolute()
            || step.program.starts_with(&self.repository_path)
            || step.program.starts_with(&self.work_root)
            || step
                .program
                .to_str()
                .is_none_or(|s| s.len() > super::model::MAX_TEXT_BYTES || s.contains('\0'))
            || step.argv.len() > super::model::MAX_DECLARATIONS
            || step
                .argv
                .iter()
                .any(|s| s.len() > super::model::MAX_TEXT_BYTES || s.contains('\0'))
            || step.environment.len() > super::model::MAX_DECLARATIONS
            || step.environment.iter().any(|(k, v)| {
                !environment_name(k) || v.len() > super::model::MAX_TEXT_BYTES || v.contains('\0')
            })
            || step
                .artifacts
                .iter()
                .any(|path| !super::relative_file(path))
            || step.depends_on.len() > super::model::MAX_STEPS
            || step.depends_on.iter().any(|dep| !super::component(dep))
            || step
                .target_id
                .as_deref()
                .is_some_and(|target| target.trim().is_empty() || target.len() > 256)
        {
            return Err("worker step declaration invalid".into());
        }
        Ok(())
    }
}
