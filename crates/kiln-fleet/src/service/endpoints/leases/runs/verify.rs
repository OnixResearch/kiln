//! P1.6 handoff commit scope verification and attempt-claim auto-release.

use std::io::Read as _;

const GIT_DIFF_POLL_MS: u64 = 10;
const GIT_DIFF_MAX_POLLS: u32 = 300;
const MAX_GIT_DIFF_BYTES: u64 = 256 * 1024;
const MAX_GIT_DIFF_LIMIT: usize = 256 * 1024;
const MAX_HANDOFF_FILES: usize = 512;

/// Outcome of verifying changed files and releasing attempt-bound claims on handoff.
pub(super) struct HandoffClaimSummary {
    pub(super) after_fence: Option<u64>,
    pub(super) released_claims: usize,
}

impl crate::gateway::core::Service {
    /// Inspect changed files of `commit` against live claims (auto-widening free units or
    /// recording `after_fence`), then auto-release all live claims bound to `attempt`.
    pub(super) fn verify_and_release_handoff_claims(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        attempt: &kiln_types::ContentId,
        commit: &str,
        now_ms: u64,
    ) -> HandoffClaimSummary {
        let after_fence = self.check_handoff_commit_scope(implementer, attempt, commit, now_ms);
        let released_claims = self.release_attempt_claims(implementer, attempt, commit, now_ms);
        HandoffClaimSummary {
            after_fence,
            released_claims,
        }
    }

    fn check_handoff_commit_scope(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        attempt: &kiln_types::ContentId,
        commit: &str,
        now_ms: u64,
    ) -> Option<u64> {
        if self.is_in_replicated_apply() {
            return None;
        }
        let state = implementer.fleet_state().ok()?;
        let attempt_claim = state
            .claims
            .live(now_ms)
            .find(|claim| claim.attempt.as_ref() == Some(attempt))?
            .clone();
        let repo = match &attempt_claim.scope.target {
            kiln_fleet_core::FleetTarget::Repository(name) => name.clone(),
            kiln_fleet_core::FleetTarget::Machine(_) => return None,
        };
        let checkout = self.repo_checkout(&repo)?;
        let files = git_diff_tree_files(self.git_program(), &checkout, commit)?;
        if files.is_empty() {
            return None;
        }
        let units = self.repo_units(&repo);
        let input = kiln_fleet_core::HandoffCheckInput {
            manifest: units.manifest.as_ref(),
            repo: &repo,
            files: &files,
            now_ms,
        };
        let decision =
            kiln_fleet_core::check_handoff_files(&state.claims, &attempt_claim.holder, &input)
                .ok()?;
        match decision {
            kiln_fleet_core::HandoffScopeDecision::Covered => None,
            kiln_fleet_core::HandoffScopeDecision::AutoWiden(scopes) => {
                self.auto_widen_handoff_scopes(
                    implementer,
                    (&attempt_claim, attempt),
                    (scopes, &units),
                    now_ms,
                );
                None
            }
            kiln_fleet_core::HandoffScopeDecision::EnqueueAfter {
                blocking_fence,
                scopes,
            } => {
                let scope_texts: Vec<String> = scopes
                    .iter()
                    .map(kiln_fleet_core::FleetScope::text)
                    .collect();
                crate::log::info(
                    "api.handoff_enqueue_after",
                    serde_json::json!({
                        "attempt": attempt,
                        "commit": commit,
                        "blocking_fence": blocking_fence,
                        "scopes": scope_texts,
                    }),
                );
                Some(blocking_fence)
            }
        }
    }

    fn auto_widen_handoff_scopes(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        target: (&kiln_fleet_core::FleetClaim, &kiln_types::ContentId),
        expansion: (
            Vec<kiln_fleet_core::FleetScope>,
            &crate::gateway::leases::scoping::manifest::RepoUnits,
        ),
        now_ms: u64,
    ) {
        let (attempt_claim, attempt) = target;
        let (scopes, units) = expansion;
        let Some(first) = scopes.first() else {
            return;
        };
        let lease_ms = self
            .config
            .policy
            .claim_lease_ms
            .min(kiln_fleet_core::max_lease_for(first));
        let scope_texts: Vec<String> = scopes
            .iter()
            .map(kiln_fleet_core::FleetScope::text)
            .collect();
        let cmd = kiln_fleet_core::ClaimCommand::AcquireSet {
            scopes,
            holder: attempt_claim.holder.clone(),
            purpose: format!("handoff auto-widen for {}", attempt.as_str()),
            lease_ms,
            attempt: Some(attempt.clone()),
            force_whole: false,
            whole_reason: None,
            pinned: Vec::new(),
            known_units: units.known_units(),
            holder_pid: attempt_claim.holder_pid,
            rex_block_id: attempt_claim.rex_block_id.clone(),
        };
        match implementer.fleet_claim(cmd, now_ms, &self.config.machine, &[]) {
            Ok((_, effects)) => {
                crate::gateway::leases::scoping::wait::log_claim_effects(&effects);
                crate::log::info(
                    "api.handoff_auto_widen",
                    serde_json::json!({ "attempt": attempt, "scopes": scope_texts }),
                );
            }
            Err(error) => crate::log::warn(
                "api.handoff_auto_widen_failed",
                serde_json::json!({ "attempt": attempt, "error": error }),
            ),
        }
    }

    fn release_attempt_claims(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        attempt: &kiln_types::ContentId,
        commit: &str,
        now_ms: u64,
    ) -> usize {
        let Ok(state) = implementer.fleet_state() else {
            return 0;
        };
        let targets: Vec<(kiln_types::ContentId, u64)> = state
            .claims
            .claims
            .values()
            .filter(|claim| {
                claim.attempt.as_ref() == Some(attempt)
                    && claim.state == kiln_fleet_core::ClaimState::Open
            })
            .map(|claim| (claim.identity.clone(), claim.fence))
            .collect();
        let short_commit = commit.get(..12).unwrap_or(commit);
        let note = format!("attempt handoff {short_commit}");
        let mut released = 0usize;
        for (identity, fence) in targets {
            match implementer.fleet_claim(
                kiln_fleet_core::ClaimCommand::Release {
                    identity: identity.clone(),
                    fence,
                    note: note.clone(),
                },
                now_ms,
                &self.config.machine,
                &[],
            ) {
                Ok((kiln_fleet_core::ClaimOutcome::Released(claim), _)) => {
                    released = released.saturating_add(1);
                    if let Some(issue_identifier) =
                        self.resolve_linear_issue_for_claim(&claim, implementer)
                    {
                        self.mirror_linear_event(
                            kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Release {
                                issue_identifier,
                                holder: format!(
                                    "{}@{}/{}",
                                    claim.holder.tool, claim.holder.host, claim.holder.session
                                ),
                                scope: claim.scope.text(),
                                fence: claim.fence,
                                reason: note.clone(),
                                expired: false,
                            },
                        );
                    }
                }
                Ok(_) => {}
                Err(error) => crate::log::warn(
                    "api.handoff_claim_release_failed",
                    serde_json::json!({ "attempt": attempt, "claim": identity, "error": error }),
                ),
            }
        }
        released
    }

    fn git_program(&self) -> &std::path::Path {
        self.config
            .capture
            .as_ref()
            .map_or_else(|| std::path::Path::new("git"), |cap| cap.git.as_path())
    }
}

fn terminate_child(child: &mut std::process::Child) {
    if child.kill().is_err() {
        // Already exited.
    }
    if child.wait().is_err() {
        // Already reaped.
    }
}

fn git_diff_tree_files(
    git: &std::path::Path,
    checkout: &std::path::Path,
    commit: &str,
) -> Option<Vec<String>> {
    if !checkout.is_dir() {
        return None;
    }
    let mut child = std::process::Command::new(git)
        .arg("-C")
        .arg(checkout)
        .args(["diff-tree", "--no-commit-id", "--name-only", "-r", commit])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let mut exited = None;
    for _ in 0..GIT_DIFF_MAX_POLLS {
        match child.try_wait() {
            Ok(Some(status)) => {
                exited = Some(status);
                break;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(GIT_DIFF_POLL_MS)),
            Err(_) => {
                terminate_child(&mut child);
                return None;
            }
        }
    }
    let Some(status) = exited else {
        terminate_child(&mut child);
        return None;
    };
    if !status.success() {
        return None;
    }
    let mut buf = Vec::new();
    stdout
        .take(MAX_GIT_DIFF_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_GIT_DIFF_LIMIT {
        return None;
    }
    let text = std::str::from_utf8(&buf).ok()?;
    Some(
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(MAX_HANDOFF_FILES)
            .map(str::to_owned)
            .collect(),
    )
}
