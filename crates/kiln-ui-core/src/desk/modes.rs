//! Keyboard mode handlers (`Normal`, `Input`, `Command`) and draft preservation.

use alloc::string::ToString;

impl super::WorkspaceState {
    pub(super) fn handle_key(
        &mut self,
        event: crate::bindings::KeyEvent,
        now_ms: u64,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        if event.key == crate::bindings::Key::Esc {
            self.save_active_draft();
            self.mode = crate::bindings::Mode::Normal;
            self.pending_chord = None;
            self.dock = crate::geom::Layer1Dock::None;
            self.overlay = crate::geom::Layer2Overlay::None;
            return alloc::vec::Vec::new();
        }

        match self.mode {
            crate::bindings::Mode::Input => self.handle_input_mode_key(event, now_ms),
            crate::bindings::Mode::Command => self.handle_command_mode_key(event, now_ms),
            crate::bindings::Mode::Normal => {
                let cmd = crate::bindings::decode_normal_key(event, self.pending_chord);
                self.execute_command(cmd, now_ms)
            }
        }
    }

    fn handle_input_mode_key(
        &mut self,
        event: crate::bindings::KeyEvent,
        now_ms: u64,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        match event.key {
            crate::bindings::Key::Char(ch)
                if !event.mods.ctrl && !event.mods.alt && !event.mods.meta =>
            {
                if let crate::geom::Layer1Dock::SteeringBar { draft, .. } = &mut self.dock {
                    draft.push(ch);
                }
                alloc::vec::Vec::new()
            }
            crate::bindings::Key::Backspace => {
                if let crate::geom::Layer1Dock::SteeringBar { draft, .. } = &mut self.dock {
                    draft.pop();
                }
                alloc::vec::Vec::new()
            }
            crate::bindings::Key::Enter if !event.mods.shift => self.submit_steering_bar(now_ms),
            _ => alloc::vec::Vec::new(),
        }
    }

    fn submit_steering_bar(&mut self, now_ms: u64) -> alloc::vec::Vec<crate::engine::UiEffect> {
        let (target, payload) = match &self.dock {
            crate::geom::Layer1Dock::SteeringBar { target, draft } => {
                let trimmed = draft.trim().to_string();
                if trimmed.is_empty() {
                    return alloc::vec::Vec::new();
                }
                (target.clone(), trimmed)
            }
            _ => return alloc::vec::Vec::new(),
        };
        let (verb, target_ref, draft_key) = match target {
            crate::geom::SteeringMode::PromptAgent { target_id, .. } => (
                crate::policy::Verb::PromptAgent,
                crate::pick::TypedRef::new(
                    crate::locator::ObjectKind::Attempt,
                    target_id.clone(),
                    None,
                ),
                target_id,
            ),
            crate::geom::SteeringMode::AnswerDecision { decision_id, .. } => (
                crate::policy::Verb::AnswerDecision,
                crate::pick::TypedRef::new(
                    crate::locator::ObjectKind::Decision,
                    decision_id.clone(),
                    None,
                ),
                decision_id,
            ),
            crate::geom::SteeringMode::CommentReview { change_id } => (
                crate::policy::Verb::CommentReview,
                crate::pick::TypedRef::new(
                    crate::locator::ObjectKind::JjChange,
                    change_id.clone(),
                    None,
                ),
                change_id,
            ),
        };
        if let Err(reason) = self.guard_mutation(now_ms, verb, false) {
            return self.block(reason);
        }
        self.drafts.remove(&draft_key);
        self.mode = crate::bindings::Mode::Normal;
        self.dock = crate::geom::Layer1Dock::None;
        let req_id = self.allocate_request_id(verb, &target_ref);
        alloc::vec![crate::engine::UiEffect::DispatchMutation {
            request_id: req_id,
            verb,
            targets: alloc::vec![target_ref],
            payload: Some(payload),
        }]
    }

    fn handle_command_mode_key(
        &mut self,
        event: crate::bindings::KeyEvent,
        now_ms: u64,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        if let Some(effects) = self.try_confirm_tier2b(event, now_ms) {
            return effects;
        }
        if let Some(effects) = self.try_handle_tier3_guard(event, now_ms) {
            return effects;
        }
        self.handle_text_command_key(event)
    }

    fn try_confirm_tier2b(
        &mut self,
        event: crate::bindings::KeyEvent,
        now_ms: u64,
    ) -> Option<alloc::vec::Vec<crate::engine::UiEffect>> {
        let crate::geom::Layer1Dock::Tier2bConfirm {
            verb, target_ids, ..
        } = &self.dock
        else {
            return None;
        };
        if !matches!(
            event.key,
            crate::bindings::Key::Char('y') | crate::bindings::Key::Enter
        ) {
            return None;
        }
        let verb = *verb;
        let targets: alloc::vec::Vec<crate::pick::TypedRef> = self
            .selection
            .active_targets()
            .into_iter()
            .filter(|t| target_ids.iter().any(|id| id == &t.id))
            .collect();
        if let Err(reason) = self.guard_mutation(now_ms, verb, targets.len() >= 2) {
            return Some(self.block(reason));
        }
        self.mode = crate::bindings::Mode::Normal;
        self.dock = crate::geom::Layer1Dock::None;
        if targets.len() >= 2 {
            self.receipt_ledger.reset(verb);
        }
        let first = targets.first().cloned();
        let req_id = match first {
            Some(ref t) => self.allocate_request_id(verb, t),
            None => {
                return Some(
                    self.block(crate::policy::MutationBlockReason::MissingFenceOrIdentity),
                );
            }
        };
        Some(alloc::vec![crate::engine::UiEffect::DispatchMutation {
            request_id: req_id,
            verb,
            targets,
            payload: None,
        }])
    }

    fn try_handle_tier3_guard(
        &mut self,
        event: crate::bindings::KeyEvent,
        now_ms: u64,
    ) -> Option<alloc::vec::Vec<crate::engine::UiEffect>> {
        let crate::geom::Layer2Overlay::Tier3DestructiveGuard {
            verb,
            target_id,
            fence,
            reason,
            stale_shifted,
            ..
        } = &mut self.overlay
        else {
            return None;
        };
        match event.key {
            crate::bindings::Key::Char(ch)
                if !event.mods.ctrl && !event.mods.alt && !event.mods.meta =>
            {
                reason.push(ch);
                Some(alloc::vec::Vec::new())
            }
            crate::bindings::Key::Backspace => {
                reason.pop();
                Some(alloc::vec::Vec::new())
            }
            crate::bindings::Key::Enter => {
                let trimmed = reason.trim().to_string();
                if trimmed.is_empty() || *stale_shifted {
                    return Some(alloc::vec::Vec::new());
                }
                let verb = *verb;
                let target = crate::pick::TypedRef::new(
                    crate::locator::ObjectKind::Attempt,
                    target_id.clone(),
                    *fence,
                );
                if let Err(block_reason) = self.guard_mutation(now_ms, verb, false) {
                    return Some(self.block(block_reason));
                }
                self.mode = crate::bindings::Mode::Normal;
                self.overlay = crate::geom::Layer2Overlay::None;
                let req_id = self.allocate_request_id(verb, &target);
                Some(alloc::vec![crate::engine::UiEffect::DispatchMutation {
                    request_id: req_id,
                    verb,
                    targets: alloc::vec![target],
                    payload: Some(trimmed),
                }])
            }
            _ => Some(alloc::vec::Vec::new()),
        }
    }

    fn handle_text_command_key(
        &mut self,
        event: crate::bindings::KeyEvent,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        match event.key {
            crate::bindings::Key::Char(ch)
                if !event.mods.ctrl && !event.mods.alt && !event.mods.meta =>
            {
                match &mut self.dock {
                    crate::geom::Layer1Dock::CommandBar { input } => input.push(ch),
                    crate::geom::Layer1Dock::FilterBar { query } => query.push(ch),
                    _ => {}
                }
                if let crate::geom::Layer2Overlay::FuzzyPicker { query } = &mut self.overlay {
                    query.push(ch);
                }
                alloc::vec::Vec::new()
            }
            crate::bindings::Key::Backspace => {
                match &mut self.dock {
                    crate::geom::Layer1Dock::CommandBar { input } => {
                        input.pop();
                    }
                    crate::geom::Layer1Dock::FilterBar { query } => {
                        query.pop();
                    }
                    _ => {}
                }
                if let crate::geom::Layer2Overlay::FuzzyPicker { query } = &mut self.overlay {
                    query.pop();
                }
                alloc::vec::Vec::new()
            }
            crate::bindings::Key::Enter => {
                self.mode = crate::bindings::Mode::Normal;
                self.dock = crate::geom::Layer1Dock::None;
                self.overlay = crate::geom::Layer2Overlay::None;
                alloc::vec::Vec::new()
            }
            _ => alloc::vec::Vec::new(),
        }
    }

    fn save_active_draft(&mut self) {
        if let crate::geom::Layer1Dock::SteeringBar { target, draft } = &self.dock {
            let key = match target {
                crate::geom::SteeringMode::PromptAgent { target_id, .. }
                | crate::geom::SteeringMode::AnswerDecision {
                    decision_id: target_id,
                    ..
                }
                | crate::geom::SteeringMode::CommentReview {
                    change_id: target_id,
                } => target_id.clone(),
            };
            if !draft.is_empty() {
                self.drafts.insert(key, draft.clone());
            }
        }
    }
}
