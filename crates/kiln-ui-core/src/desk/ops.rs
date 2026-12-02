//! Contextual verb resolution, safety-tier dispatch, and mutation guards.

use alloc::string::ToString;

impl super::WorkspaceState {
    pub(super) fn invoke_verb(
        &mut self,
        raw_verb: crate::policy::Verb,
        now_ms: u64,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        let verb = self.contextualize_verb(raw_verb);

        if matches!(
            verb,
            crate::policy::Verb::YankIdentity
                | crate::policy::Verb::YankUrl
                | crate::policy::Verb::YankAttach
                | crate::policy::Verb::YankCli
        ) {
            return alloc::vec![crate::engine::UiEffect::YankToClipboard {
                verb,
                targets: self.selection.active_targets(),
            }];
        }

        let tier = match self.selection.admit_verb(verb) {
            Ok(t) => t,
            Err(reason) => return self.block(reason),
        };

        if let Some(outcome) = self.cursor_run_outcome
            && let Err(reason) = crate::policy::check_run_verb(outcome, verb)
        {
            return self.block(reason);
        }

        if verb.is_read_only() {
            return self.dispatch_read_only_verb(verb);
        }

        let targets = self.selection.active_targets();
        if let Err(reason) = self.guard_mutation(now_ms, verb, targets.len() >= 2) {
            return self.block(reason);
        }

        self.dispatch_mutating_verb(verb, tier, targets)
    }

    fn dispatch_read_only_verb(
        &mut self,
        verb: crate::policy::Verb,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        let targets = self.selection.active_targets();
        if verb == crate::policy::Verb::OpenSplits {
            return targets
                .into_iter()
                .map(|target| crate::engine::UiEffect::InspectTarget {
                    target,
                    new_split: true,
                })
                .collect();
        }
        if verb == crate::policy::Verb::PipeContext {
            if let Some(first) = targets.first() {
                self.mode = crate::bindings::Mode::Input;
                self.dock = crate::geom::Layer1Dock::SteeringBar {
                    target: crate::geom::SteeringMode::PromptAgent {
                        machine: alloc::string::String::from("active"),
                        target_id: first.id.clone(),
                    },
                    draft: alloc::format!("Context: {:?} {}", first.kind, first.id),
                };
            }
            return alloc::vec::Vec::new();
        }
        alloc::vec::Vec::new()
    }

    fn dispatch_mutating_verb(
        &mut self,
        verb: crate::policy::Verb,
        tier: crate::policy::SafetyTier,
        targets: alloc::vec::Vec<crate::pick::TypedRef>,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        match tier {
            crate::policy::SafetyTier::Tier1Instant => {
                let Some(first) = targets.first().cloned() else {
                    return self.block(crate::policy::MutationBlockReason::MissingFenceOrIdentity);
                };
                let req_id = self.allocate_request_id(verb, &first);
                alloc::vec![crate::engine::UiEffect::DispatchMutation {
                    request_id: req_id,
                    verb,
                    targets,
                    payload: None,
                }]
            }
            crate::policy::SafetyTier::Tier2aInput => self.open_steering_bar(verb, &targets),
            crate::policy::SafetyTier::Tier2bInlineConfirm => {
                let target_ids: alloc::vec::Vec<alloc::string::String> =
                    targets.iter().map(|t| t.id.clone()).collect();
                let summary =
                    alloc::format!("{verb:?} ({} target(s))? [y/Enter] [Esc]", target_ids.len());
                self.mode = crate::bindings::Mode::Command;
                self.dock = crate::geom::Layer1Dock::Tier2bConfirm {
                    verb,
                    summary,
                    target_ids,
                };
                alloc::vec::Vec::new()
            }
            crate::policy::SafetyTier::Tier3DestructiveOverlay => {
                self.open_tier3_overlay(verb, &targets)
            }
        }
    }

    fn open_steering_bar(
        &mut self,
        verb: crate::policy::Verb,
        targets: &[crate::pick::TypedRef],
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        let Some(first) = targets.first() else {
            return self.block(crate::policy::MutationBlockReason::MissingFenceOrIdentity);
        };
        let (steering_mode, initial_draft) = match (verb, first.kind) {
            (crate::policy::Verb::NudgeAgentPrefill, _) => (
                crate::geom::SteeringMode::PromptAgent {
                    machine: alloc::string::String::from("focused"),
                    target_id: first.id.clone(),
                },
                super::DEFAULT_NUDGE_TEMPLATE.to_string(),
            ),
            (_, crate::locator::ObjectKind::Decision) => (
                crate::geom::SteeringMode::AnswerDecision {
                    decision_id: first.id.clone(),
                    target_id: first.id.clone(),
                },
                self.drafts.get(&first.id).cloned().unwrap_or_default(),
            ),
            (_, crate::locator::ObjectKind::JjChange) => (
                crate::geom::SteeringMode::CommentReview {
                    change_id: first.id.clone(),
                },
                self.drafts.get(&first.id).cloned().unwrap_or_default(),
            ),
            _ => (
                crate::geom::SteeringMode::PromptAgent {
                    machine: alloc::string::String::from("focused"),
                    target_id: first.id.clone(),
                },
                self.drafts.get(&first.id).cloned().unwrap_or_default(),
            ),
        };
        self.mode = crate::bindings::Mode::Input;
        self.dock = crate::geom::Layer1Dock::SteeringBar {
            target: steering_mode,
            draft: initial_draft,
        };
        alloc::vec::Vec::new()
    }

    fn open_tier3_overlay(
        &mut self,
        verb: crate::policy::Verb,
        targets: &[crate::pick::TypedRef],
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        let Some(first) = targets.first() else {
            return self.block(crate::policy::MutationBlockReason::MissingFenceOrIdentity);
        };
        let cli_command = match verb {
            crate::policy::Verb::ForceReleaseClaim => alloc::format!(
                "kiln-fleet release --claim {} --fence {}",
                first.id,
                first.fence_or_version.unwrap_or(0)
            ),
            crate::policy::Verb::CancelAttempt => {
                alloc::format!("kiln-fleet attempts cancel {}", first.id)
            }
            crate::policy::Verb::CancelRun => alloc::format!("kiln ci cancel {}", first.id),
            _ => alloc::format!("kiln {verb:?}"),
        };
        self.mode = crate::bindings::Mode::Command;
        self.overlay = crate::geom::Layer2Overlay::Tier3DestructiveGuard {
            verb,
            target_id: first.id.clone(),
            fence: first.fence_or_version,
            cli_command,
            reason: alloc::string::String::new(),
            stale_shifted: false,
        };
        alloc::vec::Vec::new()
    }

    fn contextualize_verb(&self, raw: crate::policy::Verb) -> crate::policy::Verb {
        let primary_kind = self.selection.primary.as_ref().map(|r| r.kind);
        match (raw, primary_kind) {
            (crate::policy::Verb::RenewClaim30m, Some(crate::locator::ObjectKind::CiRun)) => {
                crate::policy::Verb::RerunExact
            }
            (crate::policy::Verb::PromptAgent, Some(crate::locator::ObjectKind::Decision)) => {
                crate::policy::Verb::AnswerDecision
            }
            (crate::policy::Verb::CancelAttempt, Some(crate::locator::ObjectKind::Claim)) => {
                crate::policy::Verb::ForceReleaseClaim
            }
            (crate::policy::Verb::CancelAttempt, Some(crate::locator::ObjectKind::CiRun)) => {
                crate::policy::Verb::CancelRun
            }
            (crate::policy::Verb::CancelAttempt, Some(crate::locator::ObjectKind::Repository)) => {
                crate::policy::Verb::RemoveRepoFromCatalog
            }
            _ => raw,
        }
    }

    pub(super) fn guard_mutation(
        &self,
        now_ms: u64,
        verb: crate::policy::Verb,
        is_multi: bool,
    ) -> Result<(), crate::policy::MutationBlockReason> {
        if !self.can_operate {
            return Err(crate::policy::MutationBlockReason::ReadOnlyPrincipal);
        }
        if let Some(pending) = &self.pending_mutation {
            return Err(
                crate::policy::MutationBlockReason::MutationAlreadyInFlight {
                    request_id: pending.request_id.clone(),
                },
            );
        }
        if is_multi && !verb.allowed_on_multi_select() {
            return Err(crate::policy::MutationBlockReason::SingleTargetOnly {
                verb,
                count: self.selection.active_count_usize(),
            });
        }
        self.active_freshness().check_fresh(now_ms)?;
        Ok(())
    }

    pub(super) fn allocate_request_id(
        &mut self,
        verb: crate::policy::Verb,
        target: &crate::pick::TypedRef,
    ) -> alloc::string::String {
        let seq = self.next_request_seq;
        self.next_request_seq = self.next_request_seq.saturating_add(1);
        let req_id = alloc::format!("ui-req-{seq}");
        self.pending_mutation = Some(crate::policy::PendingMutation {
            request_id: req_id.clone(),
            verb,
            target_id: target.id.clone(),
            expected_fence: target.fence_or_version,
        });
        req_id
    }

    pub(super) fn block(
        &mut self,
        reason: crate::policy::MutationBlockReason,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        self.last_blocked = Some(reason.clone());
        alloc::vec![crate::engine::UiEffect::ShowBlockedNotice { reason }]
    }
}
