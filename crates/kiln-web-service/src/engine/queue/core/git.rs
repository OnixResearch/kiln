const COMMIT_HEX_LEN: usize = 40;

pub(super) fn is_commit_hex(value: &str) -> bool {
    value.len() == COMMIT_HEX_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn acquire_local_commit(
    project: &crate::profile::ProjectProfile,
    target: &str,
    profile_error: &'static str,
    unavailable_error: &'static str,
) -> Result<kiln_ci_core::source::SourceResolution, String> {
    let provider = kiln_types::ProviderProfileId::new(format!("web-git-{}", project.id))
        .map_err(|_| profile_error)?;
    let adapter = kiln_adapter_git::LocalGitAdapter::new(
        project.repository_path.clone(),
        target.to_owned(),
        kiln_adapter_git::GitSourceProfile::pinned_local(
            provider.clone(),
            project.source_limits.clone(),
        ),
    )
    .map_err(|_| unavailable_error)?;
    kiln_adapter_git::resolve_and_acquire(&adapter, provider)
        .map_err(|_| unavailable_error.to_owned())
}

pub(crate) fn resolve_source(
    project: &crate::profile::ProjectProfile,
    reference: &str,
    exact: Option<&str>,
) -> Result<kiln_ci_core::source::SourceResolution, String> {
    if reference != project.reference && !project.admitted_references.iter().any(|r| r == reference)
    {
        return Err("source_reference_not_admitted".into());
    }
    let selected = if let Some(revision) = exact {
        if !is_commit_hex(revision) {
            return Err("source_revision_invalid".into());
        }
        let repository =
            git2::Repository::open(&project.repository_path).map_err(|_| "source_unavailable")?;
        let head = repository
            .find_reference(reference)
            .and_then(|r| r.peel_to_commit())
            .map_err(|_| "source_unavailable")?;
        let oid = git2::Oid::from_str(revision).map_err(|_| "source_revision_invalid")?;
        if oid != head.id()
            && !repository
                .graph_descendant_of(head.id(), oid)
                .map_err(|_| "source_revision_unreachable")?
        {
            return Err("source_revision_unreachable".into());
        }
        revision
    } else {
        reference
    };
    acquire_local_commit(
        project,
        selected,
        "source_profile_invalid",
        "source_unavailable",
    )
}

impl crate::engine::Engine {
    /// Internal review queue admission: candidate came from a durable, admitted
    /// integration-provider effect, not an arbitrary browser source selection.
    pub(crate) fn start_review_candidate(
        &mut self,
        project_id: &str,
        commit: &str,
        request_id: &str,
        affected: Option<crate::monorepo::RunAffected>,
    ) -> Result<crate::engine::ApiResponse, String> {
        if self.storage_failed {
            return crate::engine::api::error(503, "durable_state_unavailable");
        }
        let project = self
            .profile
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .cloned()
            .ok_or("review CI project missing")?;
        if !self.state.enrolled.contains(project_id) {
            return crate::engine::api::error(409, "project_not_enrolled");
        }
        if !crate::profile::identifier(request_id) || !is_commit_hex(commit) {
            return crate::engine::api::error(400, "review_candidate_invalid");
        }
        let fingerprint = crate::engine::identity(&(
            "kiln.review.candidate-ci.v1",
            project_id,
            commit,
            request_id,
        ))?;
        if let Some(response) = self.request_replay(request_id, &fingerprint)? {
            return Ok(response);
        }
        let resolution = acquire_local_commit(
            &project,
            commit,
            "source profile invalid",
            "candidate source unavailable",
        )?;
        self.enqueue(crate::engine::queue::RunSubmission {
            project: &project,
            request_id,
            fingerprint,
            candidate: crate::engine::queue::CandidateSource {
                resolution,
                dirty_snapshot: None,
            },
            parent: None,
            selected: Vec::new(),
            affected,
            requested_reference: None,
            requested_pull_request: None,
            requested_trigger: None,
            auto_retry: None,
            runbook: None,
            request_kind: crate::engine::model::RequestKind::Start,
        })
    }
}
