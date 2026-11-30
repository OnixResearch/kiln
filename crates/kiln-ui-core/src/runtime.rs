//! Pure `#![no_std]` + `alloc` Elm-style deterministic runtime (`weft` core contract).
//!
//! All user inputs, watch deltas, snapshot hydrations, and control-plane refresh requests
//! enter as pure [`RuntimeAction`] values into [`reduce_with_effects`], which returns
//! typed [`UiEffect`] plans for the thin shell (`iced`, Rats WASM, or Ratatui) and records
//! a bounded, deterministic [`ReplayLog`] of `(seq, action_digest, resulting_effects)`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::control_plane::ControlPlaneProjection;
use crate::fleet_snapshot::WatchBatch;
use crate::keymap::{GraphTarget, SemanticJump};
use crate::layout::DockPanelId;
use crate::safety::{MutationBlockReason, Verb};
use crate::selection::TypedRef;
use crate::{UiEvent, WorkspaceState};

/// Default maximum replay trace entries retained in memory.
pub const MAX_REPLAY_ENTRIES: usize = 512;
/// Hard ceiling on configured [`ReplayLog`] capacity.
pub const MAX_REPLAY_CAPACITY_CAP: usize = 4_096;
/// Maximum UTF-8 byte length accepted for bounded remediation request fields.
pub const MAX_REMEDIATION_FIELD_BYTES: usize = 256;
/// Maximum UTF-8 byte length emitted for a runtime notice message.
pub const MAX_NOTICE_MESSAGE_BYTES: usize = 512;

const REPLAY_HASH_DOMAIN: &[u8] = b"kiln.ui.weft.replay.v1";
const FNV_OFFSET_A: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME_A: u64 = 0x0000_0100_0000_01b3;
const FNV_OFFSET_B: u64 = 0x8422_2325_cbf2_9ce4;
const FNV_PRIME_B: u64 = 0x0000_01b3_0000_0100;

/// Severity level for user-visible notices emitted by the pure runtime.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeSeverity {
    Info,
    Warning,
    Error,
}

impl NoticeSeverity {
    const fn tag(self) -> u8 {
        match self {
            Self::Info => 1,
            Self::Warning => 2,
            Self::Error => 3,
        }
    }
}

/// Requested side effects returned by pure reducers for the thin shell to execute.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case")]
pub enum UiEffect {
    SyncUrl {
        query: String,
    },
    MoveCursor {
        delta: i8,
    },
    InspectTarget {
        target: TypedRef,
        new_split: bool,
    },
    GraphCrossJump {
        from: Option<TypedRef>,
        target: GraphTarget,
    },
    SemanticNavigate {
        direction: i8,
        target: SemanticJump,
    },
    YankToClipboard {
        verb: Verb,
        targets: Vec<TypedRef>,
    },
    DispatchMutation {
        request_id: String,
        verb: Verb,
        targets: Vec<TypedRef>,
        payload: Option<String>,
    },
    ShowBlockedNotice {
        reason: MutationBlockReason,
    },
    AdvanceCursorAfterSuccess {
        target_id: String,
    },
    FetchSnapshot,
    StartWatch {
        since_rv: u64,
    },
    ResyncFullSnapshot,
    RequestReconcilePlan,
    FetchTokens,
    FetchApprovals,
    RequestRemediationPlan {
        repository: String,
        branch: String,
        revision: String,
        candidate_id: String,
    },
    EmitNotice {
        severity: NoticeSeverity,
        message: String,
    },
}

/// Pure Elm input action fed into [`reduce_with_effects`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuntimeAction {
    /// Forward a workspace interaction event into [`WorkspaceState::reduce`].
    Workspace(UiEvent),
    /// Initial connect / full refresh sequence.
    Bootstrap,
    /// Unified `/v1/snapshot` response hydrated at `head_rv`.
    SnapshotHydrated { head_rv: u64, observed_at_ms: u64 },
    /// Incremental `/v1/watch?since=<rv>` delta batch or `410` resync marker.
    WatchBatchReceived(WatchBatch),
    /// Request dry-run `GET /v1/reconcile/plan`.
    RefreshReconcilePlan,
    /// Request read-only `GET /v1/tokens`.
    RefreshTokens,
    /// Request pending `GET /v1/approvals/pending`.
    RefreshApprovals,
    /// Request dry-run `POST /v1/remediate/plan`.
    PlanRemediation {
        repository: String,
        branch: String,
        revision: String,
        candidate_id: String,
    },
    /// Store freshly parsed read-only control-plane projections.
    ControlPlaneUpdated(ControlPlaneProjection),
    /// Change focused dock panel in the responsive tiling layout.
    FocusPanel(DockPanelId),
}

/// One deterministic step recorded in [`ReplayLog`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UiReplayEntry {
    pub seq: u64,
    pub now_ms: u64,
    pub action_digest: String,
    pub state_digest: String,
    pub resulting_effects: Vec<UiEffect>,
}

/// Bounded deterministic replay trace of `(seq, action_digest, resulting_effects)`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReplayLog {
    entries: Vec<UiReplayEntry>,
    capacity: usize,
    dropped_count: u64,
}

impl Default for ReplayLog {
    fn default() -> Self {
        Self::new(MAX_REPLAY_ENTRIES)
    }
}

impl ReplayLog {
    /// Create a bounded replay log retaining up to `capacity.min(MAX_REPLAY_CAPACITY_CAP)` entries.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: Vec::new(),
            capacity: capacity.min(MAX_REPLAY_CAPACITY_CAP),
            dropped_count: 0,
        }
    }

    /// Append one replay entry, evicting the oldest entry if at capacity.
    pub fn record(&mut self, entry: UiReplayEntry) {
        if self.capacity == 0 {
            self.dropped_count = self.dropped_count.saturating_add(1);
            return;
        }
        if self.entries.len() >= self.capacity {
            self.entries.remove(0);
            self.dropped_count = self.dropped_count.saturating_add(1);
        }
        self.entries.push(entry);
    }

    /// Borrow retained replay entries in chronological sequence order.
    #[must_use]
    pub fn entries(&self) -> &[UiReplayEntry] {
        &self.entries
    }

    /// Number of currently retained entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no entries are currently retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Configured maximum retained entry bound.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of oldest entries evicted due to the capacity bound.
    #[must_use]
    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    /// Compute a deterministic 128-bit hex digest over the entire retained trace.
    #[must_use]
    pub fn trace_digest(&self) -> String {
        let mut h = ReplayHasher::new(b"trace");
        h.update_u64(self.capacity as u64);
        h.update_u64(self.dropped_count);
        h.update_u64(self.entries.len() as u64);
        for entry in &self.entries {
            h.update_u64(entry.seq);
            h.update_u64(entry.now_ms);
            h.update_str(&entry.action_digest);
            h.update_str(&entry.state_digest);
            h.update_u64(entry.resulting_effects.len() as u64);
            for effect in &entry.resulting_effects {
                hash_effect(&mut h, effect);
            }
        }
        h.finalize_hex()
    }
}

/// Complete Elm runtime state wrapping [`WorkspaceState`], control-plane projections,
/// watch cursor, dock focus, and bounded [`ReplayLog`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuntimeState {
    pub workspace: WorkspaceState,
    pub control_plane: ControlPlaneProjection,
    pub focused_panel: DockPanelId,
    pub last_rv: u64,
    pub watch_active: bool,
    pub resync_pending: bool,
    pub replay_log: ReplayLog,
    pub next_seq: u64,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self::new(1280)
    }
}

impl RuntimeState {
    /// Initialize a clean deterministic runtime sized for `width_px`.
    #[must_use]
    pub fn new(width_px: u16) -> Self {
        Self {
            workspace: WorkspaceState::new(width_px),
            control_plane: ControlPlaneProjection::default(),
            focused_panel: DockPanelId::Fleet,
            last_rv: 0,
            watch_active: false,
            resync_pending: false,
            replay_log: ReplayLog::default(),
            next_seq: 1,
        }
    }

    /// Initialize a clean runtime with an explicit [`ReplayLog`] capacity bound.
    #[must_use]
    pub fn with_replay_capacity(width_px: u16, capacity: usize) -> Self {
        let mut state = Self::new(width_px);
        state.replay_log = ReplayLog::new(capacity);
        state
    }

    /// Compute a deterministic 128-bit hex digest of the semantic runtime state
    /// (excluding the replay log itself so each recorded step commits to post-step state).
    #[must_use]
    pub fn state_digest(&self) -> String {
        let mut h = ReplayHasher::new(b"state");
        h.update_str(self.workspace.perspective.slug());
        h.update_u64(self.workspace.viewport_tier.max_visible_panes() as u64);
        h.update_str(match self.workspace.mode {
            crate::keymap::Mode::Normal => "normal",
            crate::keymap::Mode::Input => "input",
            crate::keymap::Mode::Command => "command",
        });
        h.update_u64(u64::from(self.workspace.focused_pane.0));
        h.update_bool(self.workspace.can_operate);
        h.update_bool(self.workspace.sse_connected);
        h.update_u64(self.workspace.next_request_seq);
        h.update_u64(self.workspace.buffer_observed_ms.len() as u64);
        for (k, v) in &self.workspace.buffer_observed_ms {
            h.update_str(k);
            h.update_u64(*v);
        }
        h.update_str(self.focused_panel.slug());
        h.update_u64(self.last_rv);
        h.update_bool(self.watch_active);
        h.update_bool(self.resync_pending);
        h.update_u64(self.control_plane.tokens.len() as u64);
        for tok in &self.control_plane.tokens {
            h.update_str(&tok.token_id);
            h.update_str(&tok.role);
            h.update_u64(tok.expires_ms);
            h.update_u64(tok.revoked_at_ms.unwrap_or(0));
        }
        h.update_u64(self.control_plane.approvals.len() as u64);
        for appr in &self.control_plane.approvals {
            h.update_str(&appr.approval_id);
            h.update_str(&appr.status);
            h.update_u64(appr.pull_request_number);
        }
        h.update_u64(self.control_plane.remediations.len() as u64);
        for rem in &self.control_plane.remediations {
            h.update_str(&rem.fingerprint);
            h.update_str(&rem.action_kind);
            h.update_u64(u64::from(rem.attempt_number));
        }
        if let Some(wid) = &self.control_plane.workload_identity {
            h.update_bool(true);
            h.update_str(&wid.issuer);
            h.update_str(&wid.active_kid);
            h.update_u64(wid.key_count as u64);
        } else {
            h.update_bool(false);
        }
        h.finalize_hex()
    }
}

/// Pure Elm reducer `(state, action, now_ms) -> Vec<UiEffect>` that appends a deterministic
/// [`UiReplayEntry`] to `state.replay_log`.
pub fn reduce_with_effects(
    state: &mut RuntimeState,
    action: RuntimeAction,
    now_ms: u64,
) -> Vec<UiEffect> {
    let action_digest = digest_action(&action, now_ms);
    let effects = match action {
        RuntimeAction::Workspace(event) => state.workspace.reduce(event, now_ms),
        RuntimeAction::Bootstrap => {
            state.watch_active = false;
            state.resync_pending = false;
            vec![
                UiEffect::FetchSnapshot,
                UiEffect::FetchTokens,
                UiEffect::FetchApprovals,
            ]
        }
        RuntimeAction::SnapshotHydrated {
            head_rv,
            observed_at_ms,
        } => {
            state.last_rv = head_rv;
            state.watch_active = true;
            state.resync_pending = false;
            state
                .workspace
                .reduce(UiEvent::SseStatusChanged { connected: true }, now_ms);
            let active = state.workspace.active_buffer();
            state.workspace.reduce(
                UiEvent::BufferObserved {
                    uri: active,
                    observed_at_ms,
                },
                now_ms,
            );
            vec![UiEffect::StartWatch { since_rv: head_rv }]
        }
        RuntimeAction::WatchBatchReceived(batch) => {
            if batch.resync_required {
                state.watch_active = false;
                state.resync_pending = true;
                state
                    .workspace
                    .reduce(UiEvent::SseStatusChanged { connected: false }, now_ms);
                vec![
                    UiEffect::ResyncFullSnapshot,
                    UiEffect::EmitNotice {
                        severity: NoticeSeverity::Warning,
                        message: truncate_notice(&format!(
                            "watch resync required at rv {}",
                            batch.head_rv
                        )),
                    },
                ]
            } else if batch.head_rv < state.last_rv {
                state.watch_active = false;
                state.resync_pending = true;
                state
                    .workspace
                    .reduce(UiEvent::SseStatusChanged { connected: false }, now_ms);
                vec![
                    UiEffect::ResyncFullSnapshot,
                    UiEffect::EmitNotice {
                        severity: NoticeSeverity::Warning,
                        message: truncate_notice(&format!(
                            "watch rv regressed from {} to {}; resyncing",
                            state.last_rv, batch.head_rv
                        )),
                    },
                ]
            } else {
                state.last_rv = batch.head_rv;
                state.watch_active = true;
                state.resync_pending = false;
                state
                    .workspace
                    .reduce(UiEvent::SseStatusChanged { connected: true }, now_ms);
                let mut out = Vec::new();
                let mut refresh_tokens = false;
                let mut refresh_approvals = false;
                for ev in &batch.events {
                    if ev.resource == "tokens" || ev.resource == "api_token" {
                        refresh_tokens = true;
                    }
                    if ev.resource == "approvals" || ev.resource == "pr_approval" {
                        refresh_approvals = true;
                    }
                }
                if refresh_tokens {
                    out.push(UiEffect::FetchTokens);
                }
                if refresh_approvals {
                    out.push(UiEffect::FetchApprovals);
                }
                out.push(UiEffect::StartWatch {
                    since_rv: state.last_rv,
                });
                out
            }
        }
        RuntimeAction::RefreshReconcilePlan => vec![UiEffect::RequestReconcilePlan],
        RuntimeAction::RefreshTokens => vec![UiEffect::FetchTokens],
        RuntimeAction::RefreshApprovals => vec![UiEffect::FetchApprovals],
        RuntimeAction::PlanRemediation {
            repository,
            branch,
            revision,
            candidate_id,
        } => {
            if !valid_remediation_field(&repository)
                || !valid_remediation_field(&branch)
                || !valid_remediation_field(&revision)
                || !valid_remediation_field(&candidate_id)
            {
                vec![UiEffect::EmitNotice {
                    severity: NoticeSeverity::Error,
                    message: String::from(
                        "remediation request rejected: fields must be bounded single-line text",
                    ),
                }]
            } else {
                vec![UiEffect::RequestRemediationPlan {
                    repository,
                    branch,
                    revision,
                    candidate_id,
                }]
            }
        }
        RuntimeAction::ControlPlaneUpdated(projection) => {
            state.control_plane = projection;
            Vec::new()
        }
        RuntimeAction::FocusPanel(panel) => {
            state.focused_panel = panel;
            Vec::new()
        }
    };

    let seq = state.next_seq;
    state.next_seq = state.next_seq.saturating_add(1);
    let state_digest = state.state_digest();
    state.replay_log.record(UiReplayEntry {
        seq,
        now_ms,
        action_digest,
        state_digest,
        resulting_effects: effects.clone(),
    });
    effects
}

/// Error returned when two replay runs diverge in state or emitted effects.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ReplayDeterminismError {
    EntryCountMismatch {
        left: usize,
        right: usize,
    },
    EntryDivergence {
        index: usize,
        seq: u64,
    },
    FinalStateDivergence {
        left_digest: String,
        right_digest: String,
    },
}

/// Compare two [`ReplayLog`]s entry-by-entry for exact replay determinism.
pub fn verify_replay_logs_equal(
    left: &ReplayLog,
    right: &ReplayLog,
) -> Result<(), ReplayDeterminismError> {
    if left.len() != right.len() {
        return Err(ReplayDeterminismError::EntryCountMismatch {
            left: left.len(),
            right: right.len(),
        });
    }
    for (index, (l, r)) in left
        .entries()
        .iter()
        .zip(right.entries().iter())
        .enumerate()
    {
        if l != r {
            return Err(ReplayDeterminismError::EntryDivergence { index, seq: l.seq });
        }
    }
    if left.trace_digest() != right.trace_digest() {
        return Err(ReplayDeterminismError::FinalStateDivergence {
            left_digest: left.trace_digest(),
            right_digest: right.trace_digest(),
        });
    }
    Ok(())
}

/// Replay `actions` twice from identical clones of `initial` and prove both runs yield
/// byte-identical final state digests and identical [`ReplayLog`] traces.
pub fn verify_replay_determinism(
    initial: &RuntimeState,
    actions: &[(RuntimeAction, u64)],
) -> Result<ReplayLog, ReplayDeterminismError> {
    let mut left = initial.clone();
    let mut right = initial.clone();
    for (action, now_ms) in actions {
        let _ = reduce_with_effects(&mut left, action.clone(), *now_ms);
        let _ = reduce_with_effects(&mut right, action.clone(), *now_ms);
    }
    verify_replay_logs_equal(&left.replay_log, &right.replay_log)?;
    let left_digest = left.state_digest();
    let right_digest = right.state_digest();
    if left_digest != right_digest {
        return Err(ReplayDeterminismError::FinalStateDivergence {
            left_digest,
            right_digest,
        });
    }
    Ok(left.replay_log)
}

fn valid_remediation_field(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_REMEDIATION_FIELD_BYTES
        && value
            .bytes()
            .all(|byte| !byte.is_ascii_control() && byte != 0x7f)
}

fn truncate_notice(raw: &str) -> String {
    if raw.len() <= MAX_NOTICE_MESSAGE_BYTES {
        return String::from(raw);
    }
    let mut out = String::new();
    for ch in raw.chars() {
        if out.len().saturating_add(ch.len_utf8()) > MAX_NOTICE_MESSAGE_BYTES {
            break;
        }
        out.push(ch);
    }
    out
}

/// Pure, target-independent 128-bit framed hasher for deterministic UI replay digests.
struct ReplayHasher {
    lane_a: u64,
    lane_b: u64,
}

impl ReplayHasher {
    fn new(tag: &[u8]) -> Self {
        let mut h = Self {
            lane_a: FNV_OFFSET_A,
            lane_b: FNV_OFFSET_B,
        };
        h.update_bytes(REPLAY_HASH_DOMAIN);
        h.update_bytes(tag);
        h
    }

    fn mix_byte(&mut self, byte: u8) {
        self.lane_a ^= u64::from(byte);
        self.lane_a = self.lane_a.wrapping_mul(FNV_PRIME_A);
        self.lane_b ^= u64::from(byte.rotate_left(3) ^ 0xa5);
        self.lane_b = self.lane_b.wrapping_mul(FNV_PRIME_B);
    }

    fn update_bytes(&mut self, bytes: &[u8]) {
        for b in (bytes.len() as u64).to_le_bytes() {
            self.mix_byte(b);
        }
        for &b in bytes {
            self.mix_byte(b);
        }
    }

    fn update_str(&mut self, s: &str) {
        self.update_bytes(s.as_bytes());
    }

    fn update_u64(&mut self, n: u64) {
        for b in n.to_le_bytes() {
            self.mix_byte(b);
        }
    }

    fn update_bool(&mut self, b: bool) {
        self.mix_byte(u8::from(b));
    }

    fn finalize_hex(self) -> String {
        format!("{:016x}{:016x}", self.lane_a, self.lane_b)
    }
}

fn digest_action(action: &RuntimeAction, now_ms: u64) -> String {
    let mut h = ReplayHasher::new(b"action");
    h.update_u64(now_ms);
    match action {
        RuntimeAction::Workspace(ev) => {
            h.update_str("workspace");
            h.update_str(&format!("{ev:?}"));
        }
        RuntimeAction::Bootstrap => {
            h.update_str("bootstrap");
        }
        RuntimeAction::SnapshotHydrated {
            head_rv,
            observed_at_ms,
        } => {
            h.update_str("snapshot_hydrated");
            h.update_u64(*head_rv);
            h.update_u64(*observed_at_ms);
        }
        RuntimeAction::WatchBatchReceived(batch) => {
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
        RuntimeAction::RefreshReconcilePlan => h.update_str("refresh_reconcile_plan"),
        RuntimeAction::RefreshTokens => h.update_str("refresh_tokens"),
        RuntimeAction::RefreshApprovals => h.update_str("refresh_approvals"),
        RuntimeAction::PlanRemediation {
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
        RuntimeAction::ControlPlaneUpdated(proj) => {
            h.update_str("control_plane_updated");
            h.update_u64(proj.tokens.len() as u64);
            h.update_u64(proj.approvals.len() as u64);
            h.update_u64(proj.remediations.len() as u64);
            h.update_bool(proj.workload_identity.is_some());
        }
        RuntimeAction::FocusPanel(panel) => {
            h.update_str("focus_panel");
            h.update_str(panel.slug());
        }
    }
    h.finalize_hex()
}

fn hash_effect(h: &mut ReplayHasher, effect: &UiEffect) {
    match effect {
        UiEffect::SyncUrl { query } => {
            h.update_str("sync_url");
            h.update_str(query);
        }
        UiEffect::MoveCursor { delta } => {
            h.update_str("move_cursor");
            h.mix_byte(delta.to_le_bytes().first().copied().unwrap_or(0));
        }
        UiEffect::InspectTarget { target, new_split } => {
            h.update_str("inspect_target");
            h.update_str(&target.id);
            h.update_bool(*new_split);
        }
        UiEffect::GraphCrossJump { from, target } => {
            h.update_str("graph_cross_jump");
            h.update_str(from.as_ref().map_or("", |t| t.id.as_str()));
            h.update_str(&format!("{target:?}"));
        }
        UiEffect::SemanticNavigate { direction, target } => {
            h.update_str("semantic_navigate");
            h.mix_byte(direction.to_le_bytes().first().copied().unwrap_or(0));
            h.update_str(&format!("{target:?}"));
        }
        UiEffect::YankToClipboard { verb, targets } => {
            h.update_str("yank");
            h.update_str(&format!("{verb:?}"));
            h.update_u64(targets.len() as u64);
        }
        UiEffect::DispatchMutation {
            request_id,
            verb,
            targets,
            payload,
        } => {
            h.update_str("dispatch_mutation");
            h.update_str(request_id);
            h.update_str(&format!("{verb:?}"));
            h.update_u64(targets.len() as u64);
            h.update_str(payload.as_deref().unwrap_or(""));
        }
        UiEffect::ShowBlockedNotice { reason } => {
            h.update_str("blocked");
            h.update_str(&format!("{reason:?}"));
        }
        UiEffect::AdvanceCursorAfterSuccess { target_id } => {
            h.update_str("advance_cursor");
            h.update_str(target_id);
        }
        UiEffect::FetchSnapshot => h.update_str("fetch_snapshot"),
        UiEffect::StartWatch { since_rv } => {
            h.update_str("start_watch");
            h.update_u64(*since_rv);
        }
        UiEffect::ResyncFullSnapshot => h.update_str("resync_full_snapshot"),
        UiEffect::RequestReconcilePlan => h.update_str("request_reconcile_plan"),
        UiEffect::FetchTokens => h.update_str("fetch_tokens"),
        UiEffect::FetchApprovals => h.update_str("fetch_approvals"),
        UiEffect::RequestRemediationPlan {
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
        UiEffect::EmitNotice { severity, message } => {
            h.update_str("emit_notice");
            h.mix_byte(severity.tag());
            h.update_str(message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control_plane::{ApiTokenSummary, PrApprovalSummary};
    use crate::fleet_snapshot::WatchDelta;
    use crate::keymap::KeyEvent;

    #[test]
    fn elm_runtime_replay_determinism_holds_across_full_session() {
        let initial = RuntimeState::new(1440);
        let actions = vec![
            (RuntimeAction::Bootstrap, 1_000),
            (
                RuntimeAction::SnapshotHydrated {
                    head_rv: 10,
                    observed_at_ms: 1_050,
                },
                1_050,
            ),
            (
                RuntimeAction::WatchBatchReceived(WatchBatch {
                    head_rv: 12,
                    events: vec![
                        WatchDelta {
                            rv: 11,
                            kind: String::from("modified"),
                            resource: String::from("tokens"),
                            key: String::from("tok-1"),
                        },
                        WatchDelta {
                            rv: 12,
                            kind: String::from("added"),
                            resource: String::from("approvals"),
                            key: String::from("appr-1"),
                        },
                    ],
                    resync_required: false,
                }),
                1_100,
            ),
            (RuntimeAction::RefreshReconcilePlan, 1_200),
            (RuntimeAction::FocusPanel(DockPanelId::Approvals), 1_250),
            (
                RuntimeAction::ControlPlaneUpdated(ControlPlaneProjection {
                    tokens: vec![ApiTokenSummary {
                        token_id: String::from("tok-1"),
                        label: String::from("bot"),
                        owner: String::from("alice"),
                        role: String::from("admin"),
                        allowed_repos: vec![],
                        created_ms: 100,
                        expires_ms: 9_999,
                        revoked_at_ms: None,
                    }],
                    approvals: vec![PrApprovalSummary {
                        approval_id: String::from("appr-1"),
                        repository: String::from("onixresearch/kiln"),
                        pull_request_number: 5,
                        candidate_id: String::from("cand-1"),
                        revision: String::from("abc123"),
                        author: String::from("contrib"),
                        status: String::from("pending"),
                        decided_by: None,
                        reason: None,
                    }],
                    remediations: vec![],
                    workload_identity: None,
                }),
                1_300,
            ),
            (
                RuntimeAction::PlanRemediation {
                    repository: String::from("onixresearch/kiln"),
                    branch: String::from("main"),
                    revision: String::from("abc123"),
                    candidate_id: String::from("cand-1"),
                },
                1_400,
            ),
            (
                RuntimeAction::Workspace(UiEvent::Key(KeyEvent::char('j'))),
                1_500,
            ),
            (
                RuntimeAction::WatchBatchReceived(WatchBatch {
                    head_rv: 99,
                    events: vec![],
                    resync_required: true,
                }),
                1_600,
            ),
        ];

        let log_a = verify_replay_determinism(&initial, &actions)
            .unwrap_or_else(|_| unreachable!("identical replays must match"));
        let log_b = verify_replay_determinism(&initial, &actions)
            .unwrap_or_else(|_| unreachable!("identical replays must match"));
        assert_eq!(log_a, log_b);
        assert_eq!(log_a.len(), actions.len());
        assert_eq!(log_a.trace_digest(), log_b.trace_digest());

        // Verify key emitted effect plans along the trace.
        assert_eq!(
            log_a
                .entries()
                .first()
                .map(|e| e.resulting_effects.as_slice()),
            Some(
                [
                    UiEffect::FetchSnapshot,
                    UiEffect::FetchTokens,
                    UiEffect::FetchApprovals
                ]
                .as_slice()
            )
        );
        assert_eq!(
            log_a
                .entries()
                .get(1)
                .map(|e| e.resulting_effects.as_slice()),
            Some([UiEffect::StartWatch { since_rv: 10 }].as_slice())
        );
        assert_eq!(
            log_a
                .entries()
                .get(2)
                .map(|e| e.resulting_effects.as_slice()),
            Some(
                [
                    UiEffect::FetchTokens,
                    UiEffect::FetchApprovals,
                    UiEffect::StartWatch { since_rv: 12 }
                ]
                .as_slice()
            )
        );
        assert!(matches!(
            log_a
                .entries()
                .last()
                .and_then(|e| e.resulting_effects.first()),
            Some(UiEffect::ResyncFullSnapshot)
        ));
    }

    #[test]
    fn watch_rv_regression_and_malformed_remediation_fail_closed() {
        let mut state = RuntimeState::new(1280);
        let _ = reduce_with_effects(
            &mut state,
            RuntimeAction::SnapshotHydrated {
                head_rv: 25,
                observed_at_ms: 100,
            },
            100,
        );
        assert_eq!(state.last_rv, 25);
        assert!(state.watch_active);

        // Regressed RV (< 25) MUST trigger full resync instead of silently rewinding.
        let regressed = reduce_with_effects(
            &mut state,
            RuntimeAction::WatchBatchReceived(WatchBatch {
                head_rv: 20,
                events: vec![],
                resync_required: false,
            }),
            200,
        );
        assert!(!state.watch_active);
        assert!(state.resync_pending);
        assert_eq!(state.last_rv, 25);
        assert!(matches!(
            regressed.first(),
            Some(UiEffect::ResyncFullSnapshot)
        ));

        // Malformed remediation fields (empty or control chars) fail closed with Error notice.
        let bad_empty = reduce_with_effects(
            &mut state,
            RuntimeAction::PlanRemediation {
                repository: String::new(),
                branch: String::from("main"),
                revision: String::from("abc"),
                candidate_id: String::from("cand-1"),
            },
            300,
        );
        assert!(matches!(
            bad_empty.first(),
            Some(UiEffect::EmitNotice {
                severity: NoticeSeverity::Error,
                ..
            })
        ));

        let bad_ctrl = reduce_with_effects(
            &mut state,
            RuntimeAction::PlanRemediation {
                repository: String::from("onixresearch/kiln\nX-Inject: 1"),
                branch: String::from("main"),
                revision: String::from("abc"),
                candidate_id: String::from("cand-1"),
            },
            310,
        );
        assert!(matches!(
            bad_ctrl.first(),
            Some(UiEffect::EmitNotice {
                severity: NoticeSeverity::Error,
                ..
            })
        ));
    }

    #[test]
    fn replay_log_enforces_bounds_and_detects_divergence() {
        let mut bounded = RuntimeState::with_replay_capacity(1280, 2);
        for step in 1..=5u64 {
            let _ = reduce_with_effects(&mut bounded, RuntimeAction::RefreshTokens, step * 10);
        }
        assert_eq!(bounded.replay_log.len(), 2);
        assert_eq!(bounded.replay_log.dropped_count(), 3);
        assert_eq!(bounded.replay_log.entries().first().map(|e| e.seq), Some(4));
        assert_eq!(bounded.replay_log.entries().get(1).map(|e| e.seq), Some(5));

        // Zero capacity retains zero entries and counts every drop without panicking.
        let mut zero_cap = RuntimeState::with_replay_capacity(1280, 0);
        let _ = reduce_with_effects(&mut zero_cap, RuntimeAction::RefreshApprovals, 10);
        assert!(zero_cap.replay_log.is_empty());
        assert_eq!(zero_cap.replay_log.dropped_count(), 1);

        // Negative determinism check: diverging effect in one log is detected.
        let mut mutated = bounded.replay_log.clone();
        if let Some(entry) = mutated.entries.get_mut(0) {
            entry.resulting_effects.push(UiEffect::FetchApprovals);
        }
        assert_eq!(
            verify_replay_logs_equal(&bounded.replay_log, &mutated),
            Err(ReplayDeterminismError::EntryDivergence { index: 0, seq: 4 })
        );
    }
}
