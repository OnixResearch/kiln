use std::io::Read as _;

impl super::ServiceProfile {
    // r[impl kiln.web.enrollment]
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|_| "profile cannot be opened")?;
        let mut bytes = Vec::new();
        file.take((super::MAX_PROFILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| "profile cannot be read")?;
        if bytes.len() > super::MAX_PROFILE_BYTES {
            return Err("profile exceeds byte bound".into());
        }
        let mut has_ignored = false;
        let mut decoder = serde_json::Deserializer::from_slice(&bytes);
        let profile: Self = serde_ignored::deserialize(&mut decoder, |_| has_ignored = true)
            .map_err(|_| "profile is not a typed service profile")?;
        decoder.end().map_err(|_| "profile has trailing input")?;
        if has_ignored {
            return Err("profile contains unsupported nested fields".into());
        }
        profile.admit()?;
        Ok(profile)
    }

    pub fn admit(&self) -> Result<(), String> {
        self.admit_feeds()?;
        self.admit_header()?;
        self.admit_bounds()?;
        self.admit_projects()?;
        self.admit_repositories()?;
        Ok(())
    }

    fn admit_feeds(&self) -> Result<(), String> {
        if let Some(feeds) = &self.feeds
            && (!super::absolute(&feeds.token_file)
                || feeds.token_file == self.operator_token_file
                || feeds.token_file == self.worker_token_file
                || feeds.max_subscriptions == 0
                || feeds.max_subscriptions > crate::feeds::ABSOLUTE_MAX_SUBSCRIPTIONS
                || feeds.max_entries_per_feed == 0
                || feeds.max_entries_per_feed > crate::feeds::ABSOLUTE_MAX_ENTRIES_PER_FEED
                || feeds.max_feed_bytes < 4096
                || feeds.max_feed_bytes > crate::feeds::ABSOLUTE_MAX_FEED_BYTES
                || feeds.max_redirects > crate::feeds::ABSOLUTE_MAX_REDIRECTS
                || feeds.timeout_seconds == 0
                || feeds.timeout_seconds > crate::feeds::ABSOLUTE_MAX_TIMEOUT_SECONDS
                || (feeds.refresh_interval_ms != 0
                    && !(crate::feeds::MIN_REFRESH_INTERVAL_MS
                        ..=crate::feeds::MAX_REFRESH_INTERVAL_MS)
                        .contains(&feeds.refresh_interval_ms)))
        {
            return Err("invalid repository feed policy".into());
        }
        Ok(())
    }

    fn admit_header(&self) -> Result<(), String> {
        if self.schema != super::PROFILE_SCHEMA
            || !super::identifier(&self.service_id)
            || self.listen_address.port() == 0
            || !super::absolute(&self.state_directory)
            || !super::absolute(&self.operator_token_file)
            || !super::absolute(&self.worker_token_file)
            || self.operator_token_file == self.worker_token_file
            || self.tls.min_version != "TLS1.3"
            || !super::absolute(std::path::Path::new(&self.tls.certificate_path))
            || !super::absolute(std::path::Path::new(&self.tls.private_key_path))
        {
            return Err("invalid service schema, identity, TLS or authority paths".into());
        }
        let authority = self
            .origin
            .strip_prefix("https://")
            .ok_or("origin must use HTTPS")?;
        if authority.is_empty()
            || authority.contains(['/', '?', '#', '@'])
            || authority
                .bytes()
                .any(|c| c.is_ascii_whitespace() || c.is_ascii_control())
        {
            return Err("origin must be one registered HTTPS authority".into());
        }
        Ok(())
    }

    fn admit_bounds(&self) -> Result<(), String> {
        let b = &self.bounds;
        if [
            b.max_request_bytes,
            b.max_response_bytes,
            b.max_header_bytes,
            b.max_connections,
            b.max_projects,
            b.max_runs,
            b.max_artifact_bytes,
            b.max_artifacts,
            b.max_run_artifact_bytes,
            b.max_total_artifact_bytes,
            b.max_log_read_bytes,
            b.max_requests,
            b.max_events_per_run,
            b.max_state_bytes,
        ]
        .contains(&0)
            || b.timeout_seconds == 0
            || b.poll_interval_ms == 0
            || b.max_connections > 64
            || b.max_request_bytes > 67_108_864
            || b.max_response_bytes < 1024
            || b.max_header_bytes > 65_536
            || b.max_events_per_run < 4
            || b.max_requests < b.max_runs
            || b.max_state_bytes < super::MAX_PROFILE_BYTES
            || b.max_artifact_bytes > b.max_run_artifact_bytes
            || b.max_run_artifact_bytes > b.max_total_artifact_bytes
            || b.max_artifact_bytes
                .checked_mul(4)
                .and_then(|n| n.checked_div(3))
                .and_then(|n| n.checked_add(4096))
                .is_none_or(|n| n > b.max_request_bytes)
            || self.projects.is_empty()
            || self.projects.len() > b.max_projects
        {
            return Err("invalid named service bounds".into());
        }
        Ok(())
    }

    fn admit_projects(&self) -> Result<(), String> {
        let b = &self.bounds;
        let mut ids = std::collections::BTreeSet::new();
        for project in &self.projects {
            if !super::identifier(&project.id)
                || project.id.len() > 100
                || !ids.insert(&project.id)
                || project.label.is_empty()
                || project.label.len() > 256
                || !super::absolute(&project.repository_path)
                || project.reference.is_empty()
                || project.reference.len() > 1024
                || !super::absolute(&project.workflow.socket_path)
                || project.workflow.bounds.max_log_read_bytes > b.max_log_read_bytes
                || project.retry_failed > super::MAX_RETRY_FAILED
                || [
                    project.source_limits.max_entries,
                    project.source_limits.max_path_bytes,
                    project.source_limits.max_file_bytes,
                    project.source_limits.max_total_bytes,
                ]
                .contains(&0)
            {
                return Err("invalid or duplicate allowlisted project".into());
            }
            admit_project_references(project)?;
            admit_project_nix_build(project)?;
            let lattice = project.lattice(b.max_runs)?;
            kiln_adapter_lattice::admit_profile(&lattice)
                .map_err(|_| "unsupported Lattice profile")?;
            project.transport()?;
            let identity = crate::engine::identity(&project.workflow)?;
            let plan = crate::engine::model::workflow_plan(project, &identity, &identity, None)?;
            project.admit_execution_plan(&plan, b.max_runs)?;
        }
        Ok(())
    }

    // r[impl kiln.monorepo.scope]
    // r[impl kiln.monorepo.scope.scenario.invalid]
    /// Scope admission plus the shared-repository rules: every scope is
    /// admitted (errors name project and field), at most
    /// `MAX_PROJECTS_PER_REPOSITORY` projects share one repository, and
    /// projects resolving to one directory spell one canonical path.
    fn admit_repositories(&self) -> Result<(), String> {
        let mut repositories: std::collections::BTreeMap<String, (&std::path::Path, usize)> =
            std::collections::BTreeMap::new();
        let mut resolved: std::collections::BTreeMap<std::path::PathBuf, &std::path::Path> =
            std::collections::BTreeMap::new();
        for project in &self.projects {
            project.admitted_scope()?;
            let key = super::canonical_repository(&project.repository_path);
            let entry = repositories
                .entry(key)
                .or_insert((project.repository_path.as_path(), 0));
            if entry.0 != project.repository_path.as_path() {
                return Err(format!(
                    "project {} repository_path must use the canonical spelling shared by its repository",
                    project.id
                ));
            }
            entry.1 += 1;
            if entry.1 > kiln_ci_core::monorepo::MAX_PROJECTS_PER_REPOSITORY {
                return Err(format!(
                    "project {} repository_path exceeds {} projects per repository",
                    project.id,
                    kiln_ci_core::monorepo::MAX_PROJECTS_PER_REPOSITORY
                ));
            }
            if let Ok(real) = std::fs::canonicalize(&project.repository_path) {
                let spelled = resolved
                    .entry(real)
                    .or_insert(project.repository_path.as_path());
                if *spelled != project.repository_path.as_path() {
                    return Err(format!(
                        "project {} repository_path must use the canonical spelling shared by its repository",
                        project.id
                    ));
                }
            }
        }
        Ok(())
    }
}

fn admit_project_references(project: &super::ProjectProfile) -> Result<(), String> {
    let mut references = std::collections::BTreeSet::new();
    if project.admitted_references.len() > 64
        || project.admitted_references.iter().any(|r| {
            r.is_empty()
                || r.len() > 1024
                || r.starts_with('-')
                || r.bytes()
                    .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
                || !references.insert(r)
        })
    {
        return Err("invalid admitted source references".into());
    }
    Ok(())
}

fn admit_project_nix_build(project: &super::ProjectProfile) -> Result<(), String> {
    if let Some(build) = &project.canonical_nix_build {
        if !super::identifier(&build.node_id)
            || build.node_id.len() > 128
            || build.source_revision.is_empty()
            || build.source_revision.len() > 1024
            || build
                .source_revision
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        {
            return Err("invalid canonical Nix build node or source revision".into());
        }
        build
            .profile
            .clone()
            .into_profile()
            .map_err(|_| "invalid canonical Nix build profile")?;
        super::canonical_nix_build_operation_identity(&project.id, build)?;
    }
    Ok(())
}
