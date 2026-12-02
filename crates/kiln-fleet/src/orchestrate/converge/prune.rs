//! Finalizer cleanup and escalation execution steps.

impl super::apply::ReconcileExecutor {
    pub(super) fn execute_finalizer_action(
        &mut self,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        action: &kiln_fleet_core::reconciler::FinalizerReconcileAction,
        now_ms: u64,
    ) -> super::model::ActionExecutionOutcome {
        match action {
            kiln_fleet_core::reconciler::FinalizerReconcileAction::ExecuteCleanup {
                attempt_id,
                key,
                attempt_number,
            } => self.execute_finalizer_cleanup(
                store,
                current_rv,
                attempt_id,
                *key,
                (*attempt_number, now_ms),
            ),
            kiln_fleet_core::reconciler::FinalizerReconcileAction::EscalateStuck {
                attempt_id,
                key,
                reason,
            } => {
                self.escalate_stuck_finalizer(store, current_rv, attempt_id, *key, (reason, now_ms))
            }
            kiln_fleet_core::reconciler::FinalizerReconcileAction::WaitBackoff {
                attempt_id,
                key,
                retry_at_ms,
            } => super::model::ActionExecutionOutcome::Deferred {
                reason: format!(
                    "backoff for {attempt_id} finalizer {} until {retry_at_ms}",
                    key.as_str()
                ),
            },
        }
    }

    fn execute_finalizer_cleanup(
        &mut self,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        attempt_id: &str,
        key: kiln_fleet_core::finalizers::FinalizerKey,
        meta: (u32, u64),
    ) -> super::model::ActionExecutionOutcome {
        let (attempt_number, now_ms) = meta;
        match self.driver.cleanup_finalizer(attempt_id, key.as_str()) {
            Ok(()) => self.complete_finalizer_cleanup(store, current_rv, attempt_id, key, meta),
            Err(error) => self.record_finalizer_cleanup_failure(
                store,
                current_rv,
                (attempt_id, key, attempt_number, now_ms),
                &error,
            ),
        }
    }

    fn complete_finalizer_cleanup(
        &mut self,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        attempt_id: &str,
        key: kiln_fleet_core::finalizers::FinalizerKey,
        meta: (u32, u64),
    ) -> super::model::ActionExecutionOutcome {
        let (attempt_number, now_ms) = meta;
        let cmd = kiln_fleet_core::finalizers::FinalizerCommand::Complete { key, now_ms };
        match store.fleet_step_finalizer(attempt_id, cmd, now_ms) {
            Ok((_, _, new_rv)) => {
                *current_rv = new_rv;
                self.finalizer_attempts
                    .remove(&(attempt_id.to_owned(), key));
                super::model::ActionExecutionOutcome::Executed {
                    detail: format!(
                        "completed finalizer {} for {attempt_id} on attempt {attempt_number}",
                        key.as_str()
                    ),
                }
            }
            Err(error) if super::wave::is_cas_or_fdb_conflict(&error) => {
                super::model::ActionExecutionOutcome::ConflictFailClosed { reason: error }
            }
            Err(error) => super::model::ActionExecutionOutcome::Failed {
                error,
                consecutive_failures: attempt_number,
            },
        }
    }

    fn record_finalizer_cleanup_failure(
        &mut self,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        target: (&str, kiln_fleet_core::finalizers::FinalizerKey, u32, u64),
        error: &str,
    ) -> super::model::ActionExecutionOutcome {
        let (attempt_id, key, attempt_number, now_ms) = target;
        let sanitized = super::wave::sanitize_single_line(error, super::port::MAX_ERROR_LINE_BYTES);
        let cmd = kiln_fleet_core::finalizers::FinalizerCommand::FailAttempt {
            key,
            error: sanitized.clone(),
            now_ms,
        };
        match store.fleet_step_finalizer(attempt_id, cmd, now_ms) {
            Ok((next_state, _, new_rv)) => {
                *current_rv = new_rv;
                let recorded = next_state
                    .attempts
                    .get(&key)
                    .copied()
                    .unwrap_or(attempt_number);
                self.finalizer_attempts
                    .insert((attempt_id.to_owned(), key), (recorded, now_ms));
                if matches!(
                    next_state.phase,
                    kiln_fleet_core::finalizers::AttemptLifecyclePhase::FinalizerStuck { .. }
                ) {
                    super::model::ActionExecutionOutcome::Escalated {
                        reason: format!(
                            "finalizer {} for {attempt_id} escalated to stuck after {recorded} failure(s): {sanitized}",
                            key.as_str()
                        ),
                    }
                } else {
                    super::model::ActionExecutionOutcome::Failed {
                        error: sanitized,
                        consecutive_failures: recorded,
                    }
                }
            }
            Err(store_err) if super::wave::is_cas_or_fdb_conflict(&store_err) => {
                super::model::ActionExecutionOutcome::ConflictFailClosed { reason: store_err }
            }
            Err(store_err) => {
                let recorded = self
                    .finalizer_attempts
                    .get(&(attempt_id.to_owned(), key))
                    .map_or(attempt_number, |(count, _)| count.saturating_add(1))
                    .min(self.max_consecutive_failures);
                self.finalizer_attempts
                    .insert((attempt_id.to_owned(), key), (recorded, now_ms));
                super::model::ActionExecutionOutcome::Failed {
                    error: format!("{sanitized} (persist failed: {store_err})"),
                    consecutive_failures: recorded,
                }
            }
        }
    }

    fn escalate_stuck_finalizer(
        &self,
        store: &mut kiln_implementer::Implementer,
        current_rv: &mut u64,
        attempt_id: &str,
        key: kiln_fleet_core::finalizers::FinalizerKey,
        meta: (&str, u64),
    ) -> super::model::ActionExecutionOutcome {
        let (reason, now_ms) = meta;
        let sanitized =
            super::wave::sanitize_single_line(reason, super::port::MAX_ERROR_LINE_BYTES);
        if let Ok(finalizers) = store.fleet_finalizers()
            && let Some(state) = finalizers.get(attempt_id)
            && matches!(
                state.phase,
                kiln_fleet_core::finalizers::AttemptLifecyclePhase::Terminating { .. }
            )
            && state.pending.contains(&key)
            && let Ok((_, _, new_rv)) = store.fleet_step_finalizer(
                attempt_id,
                kiln_fleet_core::finalizers::FinalizerCommand::FailAttempt {
                    key,
                    error: sanitized.clone(),
                    now_ms,
                },
                now_ms,
            )
        {
            *current_rv = new_rv;
        }
        super::model::ActionExecutionOutcome::Escalated { reason: sanitized }
    }
}
