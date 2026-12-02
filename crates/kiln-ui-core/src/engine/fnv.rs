//! Target-independent 128-bit framed hasher for deterministic UI replay digests.

const REPLAY_HASH_DOMAIN: &[u8] = b"kiln.ui.weft.replay.v1";
const OFFSET_A: u64 = 0xcbf2_9ce4_8422_2325;
const PRIME_A: u64 = 0x0000_0100_0000_01b3;
const OFFSET_B: u64 = 0x8422_2325_cbf2_9ce4;
const PRIME_B: u64 = 0x0000_01b3_0000_0100;

/// Pure, target-independent 128-bit framed hasher for deterministic UI replay digests.
pub(super) struct ReplayHasher {
    lane_a: u64,
    lane_b: u64,
}

impl ReplayHasher {
    pub(super) fn new(tag: &[u8]) -> Self {
        let mut h = Self {
            lane_a: OFFSET_A,
            lane_b: OFFSET_B,
        };
        h.update_bytes(REPLAY_HASH_DOMAIN);
        h.update_bytes(tag);
        h
    }

    pub(super) fn mix_byte(&mut self, byte: u8) {
        self.lane_a ^= u64::from(byte);
        self.lane_a = self.lane_a.wrapping_mul(PRIME_A);
        self.lane_b ^= u64::from(byte.rotate_left(3) ^ 0xa5);
        self.lane_b = self.lane_b.wrapping_mul(PRIME_B);
    }

    fn update_bytes(&mut self, bytes: &[u8]) {
        for b in (bytes.len() as u64).to_le_bytes() {
            self.mix_byte(b);
        }
        for &b in bytes {
            self.mix_byte(b);
        }
    }

    pub(super) fn update_str(&mut self, s: &str) {
        self.update_bytes(s.as_bytes());
    }

    pub(super) fn update_u64(&mut self, n: u64) {
        for b in n.to_le_bytes() {
            self.mix_byte(b);
        }
    }

    pub(super) fn update_bool(&mut self, b: bool) {
        self.mix_byte(u8::from(b));
    }

    pub(super) fn finalize_hex(self) -> alloc::string::String {
        alloc::format!("{:016x}{:016x}", self.lane_a, self.lane_b)
    }
}

pub(super) fn digest_state(state: &super::RuntimeState) -> alloc::string::String {
    let mut h = ReplayHasher::new(b"state");
    h.update_str(state.workspace.perspective.slug());
    h.update_u64(u64::from(state.workspace.viewport_tier.max_visible_panes()));
    h.update_str(match state.workspace.mode {
        crate::bindings::Mode::Normal => "normal",
        crate::bindings::Mode::Input => "input",
        crate::bindings::Mode::Command => "command",
    });
    h.update_u64(u64::from(state.workspace.focused_pane.0));
    h.update_bool(state.workspace.can_operate);
    h.update_bool(state.workspace.sse_connected);
    h.update_u64(state.workspace.next_request_seq);
    h.update_u64(state.workspace.buffer_observed_ms.len() as u64);
    for (k, v) in &state.workspace.buffer_observed_ms {
        h.update_str(k);
        h.update_u64(*v);
    }
    h.update_str(state.focused_panel.slug());
    h.update_u64(state.last_rv);
    h.update_bool(state.watch_active);
    h.update_bool(state.resync_pending);
    hash_control_plane(&mut h, &state.control_plane);
    h.finalize_hex()
}

fn hash_control_plane(h: &mut ReplayHasher, cp: &crate::admin::ControlPlaneProjection) {
    h.update_u64(cp.tokens.len() as u64);
    for tok in &cp.tokens {
        h.update_str(&tok.token_id);
        h.update_str(&tok.role);
        h.update_u64(tok.expires_ms);
        h.update_u64(tok.revoked_at_ms.unwrap_or(0));
    }
    h.update_u64(cp.approvals.len() as u64);
    for appr in &cp.approvals {
        h.update_str(&appr.approval_id);
        h.update_str(&appr.status);
        h.update_u64(appr.pull_request_number);
    }
    h.update_u64(cp.remediations.len() as u64);
    for rem in &cp.remediations {
        h.update_str(&rem.fingerprint);
        h.update_str(&rem.action_kind);
        h.update_u64(u64::from(rem.attempt_number));
    }
    if let Some(wid) = &cp.workload_identity {
        h.update_bool(true);
        h.update_str(&wid.issuer);
        h.update_str(&wid.active_kid);
        h.update_u64(wid.key_count as u64);
    } else {
        h.update_bool(false);
    }
}

pub(super) fn digest_action(action: &super::RuntimeAction, now_ms: u64) -> alloc::string::String {
    let mut h = ReplayHasher::new(b"action");
    h.update_u64(now_ms);
    match action {
        super::RuntimeAction::Workspace(ev) => {
            h.update_str("workspace");
            h.update_str(&alloc::format!("{ev:?}"));
        }
        super::RuntimeAction::Bootstrap => h.update_str("bootstrap"),
        super::RuntimeAction::SnapshotHydrated {
            head_rv,
            observed_at_ms,
        } => {
            h.update_str("snapshot_hydrated");
            h.update_u64(*head_rv);
            h.update_u64(*observed_at_ms);
        }
        super::RuntimeAction::WatchBatchReceived(batch) => {
            h.update_str("watch_batch");
            h.update_u64(batch.head_rv);
            h.update_bool(batch.resync_required);
            h.update_u64(batch.events.len() as u64);
            for ev in &batch.events {
                h.update_u64(ev.rv);
                h.update_str(&ev.kind);
                h.update_str(&ev.resource);
                h.update_str(&ev.key);
            }
        }
        super::RuntimeAction::RefreshReconcilePlan => h.update_str("refresh_reconcile_plan"),
        super::RuntimeAction::RefreshTokens => h.update_str("refresh_tokens"),
        super::RuntimeAction::RefreshApprovals => h.update_str("refresh_approvals"),
        super::RuntimeAction::PlanRemediation {
            repository,
            branch,
            revision,
            candidate_id,
        } => {
            h.update_str("plan_remediation");
            h.update_str(repository);
            h.update_str(branch);
            h.update_str(revision);
            h.update_str(candidate_id);
        }
        super::RuntimeAction::ControlPlaneUpdated(proj) => {
            h.update_str("control_plane_updated");
            h.update_u64(proj.tokens.len() as u64);
            h.update_u64(proj.approvals.len() as u64);
            h.update_u64(proj.remediations.len() as u64);
            h.update_bool(proj.workload_identity.is_some());
        }
        super::RuntimeAction::FocusPanel(panel) => {
            h.update_str("focus_panel");
            h.update_str(panel.slug());
        }
    }
    h.finalize_hex()
}

pub(super) fn hash_effect(h: &mut ReplayHasher, effect: &super::UiEffect) {
    match effect {
        super::UiEffect::SyncUrl { query } => {
            h.update_str("sync_url");
            h.update_str(query);
        }
        super::UiEffect::MoveCursor { delta } => {
            h.update_str("move_cursor");
            h.mix_byte(delta.to_le_bytes().first().copied().unwrap_or(0));
        }
        super::UiEffect::InspectTarget { target, new_split } => {
            h.update_str("inspect_target");
            h.update_str(&target.id);
            h.update_bool(*new_split);
        }
        super::UiEffect::GraphCrossJump { from, target } => {
            h.update_str("graph_cross_jump");
            h.update_str(from.as_ref().map_or("", |t| t.id.as_str()));
            h.update_str(&alloc::format!("{target:?}"));
        }
        super::UiEffect::SemanticNavigate { direction, target } => {
            h.update_str("semantic_navigate");
            h.mix_byte(direction.to_le_bytes().first().copied().unwrap_or(0));
            h.update_str(&alloc::format!("{target:?}"));
        }
        super::UiEffect::YankToClipboard { verb, targets } => {
            h.update_str("yank");
            h.update_str(&alloc::format!("{verb:?}"));
            h.update_u64(targets.len() as u64);
        }
        super::UiEffect::DispatchMutation {
            request_id,
            verb,
            targets,
            payload,
        } => {
            h.update_str("dispatch_mutation");
            h.update_str(request_id);
            h.update_str(&alloc::format!("{verb:?}"));
            h.update_u64(targets.len() as u64);
            h.update_str(payload.as_deref().unwrap_or(""));
        }
        super::UiEffect::ShowBlockedNotice { reason } => {
            h.update_str("blocked");
            h.update_str(&alloc::format!("{reason:?}"));
        }
        super::UiEffect::AdvanceCursorAfterSuccess { target_id } => {
            h.update_str("advance_cursor");
            h.update_str(target_id);
        }
        other => hash_control_effect(h, other),
    }
}

fn hash_control_effect(h: &mut ReplayHasher, effect: &super::UiEffect) {
    match effect {
        super::UiEffect::FetchSnapshot => h.update_str("fetch_snapshot"),
        super::UiEffect::StartWatch { since_rv } => {
            h.update_str("start_watch");
            h.update_u64(*since_rv);
        }
        super::UiEffect::ResyncFullSnapshot => h.update_str("resync_full_snapshot"),
        super::UiEffect::RequestReconcilePlan => h.update_str("request_reconcile_plan"),
        super::UiEffect::FetchTokens => h.update_str("fetch_tokens"),
        super::UiEffect::FetchApprovals => h.update_str("fetch_approvals"),
        super::UiEffect::RequestRemediationPlan {
            repository,
            branch,
            revision,
            candidate_id,
        } => {
            h.update_str("request_remediation_plan");
            h.update_str(repository);
            h.update_str(branch);
            h.update_str(revision);
            h.update_str(candidate_id);
        }
        super::UiEffect::EmitNotice { severity, message } => {
            h.update_str("emit_notice");
            h.mix_byte(severity.tag());
            h.update_str(message);
        }
        super::UiEffect::SyncUrl { .. }
        | super::UiEffect::MoveCursor { .. }
        | super::UiEffect::InspectTarget { .. }
        | super::UiEffect::GraphCrossJump { .. }
        | super::UiEffect::SemanticNavigate { .. }
        | super::UiEffect::YankToClipboard { .. }
        | super::UiEffect::DispatchMutation { .. }
        | super::UiEffect::ShowBlockedNotice { .. }
        | super::UiEffect::AdvanceCursorAfterSuccess { .. } => {}
    }
}
