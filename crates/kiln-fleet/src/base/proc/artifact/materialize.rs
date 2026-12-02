impl super::Capturer {
    /// Materialize a prepared handoff and write the handoff JSON.
    ///
    /// # Errors
    /// Returns the materialization diagnostic.
    pub fn materialize(
        prepared: &super::Prepared,
        work: &kiln_impl_core::ImplementationWork,
        attempt: &kiln_impl_core::ImplementationAttempt,
        plan: &kiln_impl_core::ImplementationDispatchPlan,
    ) -> Result<kiln_impl_core::CandidateHandoff, String> {
        let (handoff, _) = Self::materialize_with_note_outcome(prepared, work, attempt, plan)?;
        Ok(handoff)
    }

    /// Materialize a prepared handoff, write the handoff JSON unchanged, and
    /// apply optional, observation-only Git AI note preservation when enabled.
    ///
    /// # Errors
    /// Returns the materialization diagnostic.
    pub fn materialize_with_note_outcome(
        prepared: &super::Prepared,
        work: &kiln_impl_core::ImplementationWork,
        attempt: &kiln_impl_core::ImplementationAttempt,
        plan: &kiln_impl_core::ImplementationDispatchPlan,
    ) -> Result<
        (
            kiln_impl_core::CandidateHandoff,
            kiln_fleet_core::GitAiNoteOutcome,
        ),
        String,
    > {
        let handoff = kiln_implementer::verification::materialize_candidate(
            work,
            attempt,
            plan,
            &prepared.profile,
            &prepared.authority,
            &prepared.candidate_root,
            &prepared.receipt_bytes,
        )
        .map_err(|error| format!("materialization refused the candidate: {error}"))?;
        std::fs::write(
            &prepared.handoff_path,
            serde_json::to_vec_pretty(&handoff).map_err(|error| error.to_string())?,
        )
        .map_err(|error| format!("cannot write the handoff: {error}"))?;
        let note_outcome = Self::apply_git_ai_note(prepared, handoff.candidate.native_id.as_str());
        if !matches!(note_outcome, kiln_fleet_core::GitAiNoteOutcome::Disabled) {
            crate::log::event(
                if matches!(
                    note_outcome,
                    kiln_fleet_core::GitAiNoteOutcome::Incompatible { .. }
                ) {
                    "warn"
                } else {
                    "info"
                },
                "capture.git_ai_note",
                serde_json::json!({
                    "attempt": attempt.identity.as_str(),
                    "fence": attempt.fence,
                    "outcome": note_outcome,
                }),
            );
        }
        Ok((handoff, note_outcome))
    }

    /// Apply optional, observation-only Git AI note preservation for one
    /// prepared handoff onto `candidate_commit` in the authority repository.
    #[must_use]
    pub fn apply_git_ai_note(
        prepared: &super::Prepared,
        candidate_commit: &str,
    ) -> kiln_fleet_core::GitAiNoteOutcome {
        match &prepared.git_ai_note {
            super::PreparedGitAiNote::Disabled => kiln_fleet_core::GitAiNoteOutcome::Disabled,
            super::PreparedGitAiNote::Absent => kiln_fleet_core::GitAiNoteOutcome::Absent,
            super::PreparedGitAiNote::Incompatible { reason } => {
                kiln_fleet_core::GitAiNoteOutcome::Incompatible {
                    reason: reason.clone(),
                }
            }
            super::PreparedGitAiNote::Valid { source_commit, log } => {
                match kiln_implementer::verification::attach_git_ai_note_if_tree_matches(
                    &prepared.authority.repository_root,
                    source_commit,
                    candidate_commit,
                    log,
                ) {
                    Ok(outcome) => outcome,
                    Err(error) => kiln_fleet_core::GitAiNoteOutcome::Incompatible { reason: error },
                }
            }
        }
    }

    /// Run the configured verification, then publication, in order; each
    /// outcome is logged. Publication runs only after verification passed.
    pub fn run_commands(&self, config: &crate::config::FleetConfig, values: &super::Placeholders) {
        let commands = [
            ("verify", self.capture.verify_argv.as_ref()),
            ("publish", self.capture.publish_argv.as_ref()),
        ];
        for (name, argv) in commands {
            let Some(argv) = argv else {
                continue;
            };
            let outcome = self.run_command(config, argv, values);
            let is_succeeded = outcome.as_ref().is_ok_and(|code| *code == Some(0));
            crate::log::event(
                if is_succeeded { "info" } else { "warn" },
                "capture.command",
                serde_json::json!({
                    "command": name,
                    "attempt": values.attempt,
                    "fence": values.fence,
                    "exit_code": outcome.as_ref().ok().copied().flatten(),
                    "error": outcome.as_ref().err(),
                }),
            );
            if !is_succeeded {
                break;
            }
        }
    }

    fn run_command(
        &self,
        config: &crate::config::FleetConfig,
        argv: &[String],
        values: &super::Placeholders,
    ) -> Result<Option<i32>, String> {
        let arguments = super::substitute(argv, config, values);
        let (program, rest) = arguments.split_first().ok_or("command is empty")?;
        let mut child = crate::exec::Child::new(
            std::path::Path::new(program),
            &self.capture.export_root,
            super::COMMAND_TIMEOUT_MS,
            super::MAX_COMMAND_OUTPUT_BYTES,
        )
        .args(rest.iter().cloned());
        for (name, value) in &self.environment {
            child = child.env(name.clone(), value.clone());
        }
        Ok(child.run()?.exit_code)
    }
}
