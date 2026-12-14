impl super::Capturer {
    // r[impl kiln.fleet.capture]
    /// Fetch, check, export and receipt one handoff.
    ///
    /// # Errors
    /// Returns the first failed step: no authority for the repository, a
    /// failed fetch, a fetched commit other than the handed-off one, a
    /// commit not descending from the base, a failed export or a missing
    /// verification profile.
    pub fn prepare(
        &self,
        work: &kiln_impl_core::ImplementationWork,
        attempt: &kiln_impl_core::ImplementationAttempt,
        plan: &kiln_impl_core::ImplementationDispatchPlan,
        source: &super::HandoffSource,
    ) -> Result<super::Prepared, String> {
        let (authority_path, authority) = self.load_authority(&work.repository)?;
        let root = authority.repository_root.clone();
        let base = extract_git_parent(work)?;
        let disposition = self.fetch_and_verify(&root, &base, attempt, source)?;
        let (directory, candidate_root) = self.export_tree(&root, attempt, &source.commit)?;
        let receipt = kiln_implementer::verification::HerdrCandidateReceipt::for_attempt(
            work,
            attempt,
            plan,
            disposition,
            &source.commit,
            &source.session,
        )?;
        let receipt_bytes = serde_json::to_vec(&receipt).map_err(|error| error.to_string())?;
        std::fs::write(directory.join(super::RECEIPT_FILE), &receipt_bytes)
            .map_err(|error| format!("cannot write the receipt: {error}"))?;
        let git_ai_note = if self.capture.preserve_git_ai_notes {
            self.fetch_git_ai_note(&root, attempt, source)
        } else {
            super::PreparedGitAiNote::Disabled
        };
        let (profile_path, profile) = self.load_verification_profile(work)?;
        Ok(super::Prepared {
            handoff_path: directory.join(super::HANDOFF_FILE),
            directory,
            candidate_root,
            receipt,
            receipt_bytes,
            authority,
            authority_path,
            profile,
            profile_path,
            git_ai_note,
        })
    }

    fn load_verification_profile(
        &self,
        work: &kiln_impl_core::ImplementationWork,
    ) -> Result<
        (
            std::path::PathBuf,
            kiln_implementer::verification::VerificationProfile,
        ),
        String,
    > {
        let indexed_path = self
            .capture
            .verification_profiles
            .join(format!("{}.json", work.verification_profile.as_str()));
        if indexed_path.exists() {
            let profile: kiln_implementer::verification::VerificationProfile =
                serde_json::from_slice(&crate::config::read_bounded(
                    &indexed_path,
                    super::MAX_PROFILE_BYTES,
                )?)
                .map_err(|error| format!("verification profile is malformed: {error}"))?;
            return Ok((indexed_path, profile));
        }
        if let Some((configured_path, configured_id, profile)) = self
            .capture
            .load_repo_verification_profile(&work.repository)?
        {
            if configured_id == work.verification_profile {
                return Ok((configured_path, profile));
            }
            return Err(format!(
                "configured verification profile {} has identity {} but work requires {}",
                configured_path.display(),
                configured_id.as_str(),
                work.verification_profile.as_str()
            ));
        }
        let bytes = crate::config::read_bounded(&indexed_path, super::MAX_PROFILE_BYTES)?;
        let profile: kiln_implementer::verification::VerificationProfile =
            serde_json::from_slice(&bytes)
                .map_err(|error| format!("verification profile is malformed: {error}"))?;
        Ok((indexed_path, profile))
    }

    fn load_authority(
        &self,
        repository: &str,
    ) -> Result<
        (
            std::path::PathBuf,
            kiln_implementer::verification::VerifierAuthority,
        ),
        String,
    > {
        let authority_path = self
            .capture
            .repository(repository)
            .ok_or_else(|| format!("no capture authority is configured for {repository}"))?
            .authority
            .clone();
        let authority: kiln_implementer::verification::VerifierAuthority = serde_json::from_slice(
            &crate::config::read_bounded(&authority_path, super::MAX_AUTHORITY_BYTES)?,
        )
        .map_err(|error| format!("verifier authority is malformed: {error}"))?;
        Ok((authority_path, authority))
    }

    fn fetch_and_verify(
        &self,
        root: &std::path::Path,
        base: &str,
        attempt: &kiln_impl_core::ImplementationAttempt,
        source: &super::HandoffSource,
    ) -> Result<kiln_implementer::verification::HerdrCandidateDisposition, String> {
        let handoff_ref = format!("{}{}", super::HANDOFF_REF_PREFIX, attempt.identity.as_str());
        self.git(root, super::GIT_TIMEOUT_MS)
            .args([
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "--force",
                source.location.as_str(),
                &format!("+refs/heads/{}:{handoff_ref}", source.branch),
            ])
            .run()?
            .require_success()
            .map_err(|error| format!("fetching the handoff failed: {error}"))?;
        let fetched = self.git_text(
            root,
            &[
                "rev-parse",
                "--verify",
                &format!("{handoff_ref}^{{commit}}"),
            ],
        )?;
        if fetched != source.commit {
            return Err(format!(
                "the session branch is at {fetched}, not the handed-off commit {}",
                source.commit
            ));
        }
        let ancestry = self
            .git(root, super::GIT_TIMEOUT_MS)
            .args(["merge-base", "--is-ancestor", base, source.commit.as_str()])
            .run()?;
        if !ancestry.succeeded() {
            return Err(format!(
                "the handed-off commit does not descend from the base {base}: {}",
                crate::exec::detail(&ancestry.stderr)
            ));
        }
        let commit_tree =
            self.git_text(root, &["rev-parse", &format!("{}^{{tree}}", source.commit)])?;
        let base_tree = self.git_text(root, &["rev-parse", &format!("{base}^{{tree}}")])?;
        if commit_tree == base_tree {
            Ok(kiln_implementer::verification::HerdrCandidateDisposition::Unchanged)
        } else {
            Ok(kiln_implementer::verification::HerdrCandidateDisposition::Produced)
        }
    }

    fn export_tree(
        &self,
        root: &std::path::Path,
        attempt: &kiln_impl_core::ImplementationAttempt,
        commit: &str,
    ) -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
        let directory = self.capture.export_root.join(format!(
            "{}-{}",
            attempt.identity.as_str(),
            attempt.fence
        ));
        if directory.exists() {
            std::fs::remove_dir_all(&directory)
                .map_err(|error| format!("cannot clear {}: {error}", directory.display()))?;
        }
        let tree = directory.join(super::TREE_DIRECTORY);
        std::fs::create_dir_all(&tree)
            .map_err(|error| format!("cannot create {}: {error}", tree.display()))?;
        kiln_implementer::verification::export_commit_tree(root, commit, &tree)?;
        let candidate_root =
            std::fs::canonicalize(&tree).map_err(|error| format!("export is missing: {error}"))?;
        Ok((directory, candidate_root))
    }

    fn fetch_git_ai_note(
        &self,
        root: &std::path::Path,
        attempt: &kiln_impl_core::ImplementationAttempt,
        source: &super::HandoffSource,
    ) -> super::PreparedGitAiNote {
        let probe = match self
            .git(root, super::GIT_TIMEOUT_MS)
            .args([
                "ls-remote",
                source.location.as_str(),
                kiln_fleet_core::GIT_AI_NOTES_REF,
            ])
            .run()
        {
            Ok(output) if output.succeeded() => output.stdout_text().unwrap_or_default(),
            Ok(output) => {
                return super::PreparedGitAiNote::Incompatible {
                    reason: format!(
                        "probing {} failed: {}",
                        kiln_fleet_core::GIT_AI_NOTES_REF,
                        crate::exec::detail(&output.stderr)
                    ),
                };
            }
            Err(error) => {
                return super::PreparedGitAiNote::Incompatible {
                    reason: format!(
                        "probing {} failed: {error}",
                        kiln_fleet_core::GIT_AI_NOTES_REF
                    ),
                };
            }
        };
        if probe.trim().is_empty() {
            return super::PreparedGitAiNote::Absent;
        }
        self.fetch_and_parse_git_ai_note(root, attempt, source)
    }

    fn fetch_and_parse_git_ai_note(
        &self,
        root: &std::path::Path,
        attempt: &kiln_impl_core::ImplementationAttempt,
        source: &super::HandoffSource,
    ) -> super::PreparedGitAiNote {
        let notes_ref = format!(
            "{}{}",
            super::HANDOFF_NOTES_REF_PREFIX,
            attempt.identity.as_str()
        );
        match self
            .git(root, super::GIT_TIMEOUT_MS)
            .args([
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "--force",
                source.location.as_str(),
                &format!("+{}:{notes_ref}", kiln_fleet_core::GIT_AI_NOTES_REF),
            ])
            .run()
        {
            Ok(output) if output.succeeded() => {}
            Ok(output) => {
                return super::PreparedGitAiNote::Incompatible {
                    reason: format!(
                        "fetching {} failed: {}",
                        kiln_fleet_core::GIT_AI_NOTES_REF,
                        crate::exec::detail(&output.stderr)
                    ),
                };
            }
            Err(error) => {
                return super::PreparedGitAiNote::Incompatible {
                    reason: format!(
                        "fetching {} failed: {error}",
                        kiln_fleet_core::GIT_AI_NOTES_REF
                    ),
                };
            }
        }
        let bytes = match kiln_implementer::verification::read_git_ai_note_bounded(
            root,
            &notes_ref,
            &source.commit,
        ) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return super::PreparedGitAiNote::Absent,
            Err(error) => {
                return super::PreparedGitAiNote::Incompatible {
                    reason: format!(
                        "reading {} failed: {error}",
                        kiln_fleet_core::GIT_AI_NOTES_REF
                    ),
                };
            }
        };
        match kiln_fleet_core::parse_git_ai_note(&bytes, &source.commit) {
            Ok(log) => super::PreparedGitAiNote::Valid {
                source_commit: source.commit.clone(),
                log,
            },
            Err(error) => super::PreparedGitAiNote::Incompatible {
                reason: error.reason,
            },
        }
    }
}

fn extract_git_parent(work: &kiln_impl_core::ImplementationWork) -> Result<String, String> {
    work.base
        .as_ref()
        .filter(|base| {
            base.provider_namespace.as_str() == "git" && base.native_kind.as_str() == "commit"
        })
        .map(|base| base.native_id.as_str().to_owned())
        .ok_or_else(|| "work has no exact git base commit".to_owned())
}
