//! Complete deterministic state of one Kiln Factory workspace and pure reducer entry point.

mod actions;
mod modes;
mod ops;
#[cfg(test)]
mod spec;
#[cfg(test)]
mod tests;

/// Maximum saved entries in the exact-identity jump list (`C-o` / `C-i`).
pub const MAX_JUMP_HISTORY: usize = 64;

/// Default nudge template pre-filled into the Steering Bar (`n` key — never blind 1-key fire!).
pub const DEFAULT_NUDGE_TEMPLATE: &str =
    "Status check: summarize blockers or hand off current progress.";

/// Events fed into the pure workspace reducer by any thin shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UiEvent {
    Key(crate::bindings::KeyEvent),
    Resize {
        width_px: u16,
    },
    SetOperatorAuthority {
        can_operate: bool,
    },
    SseStatusChanged {
        connected: bool,
    },
    BufferObserved {
        uri: crate::locator::BufferUri,
        observed_at_ms: u64,
    },
    CursorChanged {
        target: Option<crate::pick::TypedRef>,
        run_outcome: Option<crate::policy::RunOutcome>,
    },
    MutationSettled {
        request_id: alloc::string::String,
        target_id: alloc::string::String,
        fence: Option<u64>,
        status: crate::policy::ReceiptStatus,
    },
    RestoreFromQuery {
        query: alloc::string::String,
    },
}

/// Complete deterministic state of one Kiln Factory workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceState {
    pub perspective: crate::locator::Perspective,
    pub viewport_tier: crate::geom::ViewportTier,
    pub mode: crate::bindings::Mode,
    pub pending_chord: Option<crate::bindings::PendingChord>,
    pub layout: crate::geom::SplitTree,
    pub focused_pane: crate::geom::PaneId,
    pub zoomed_pane: Option<crate::geom::PaneId>,
    pub next_pane_id: u16,
    pub can_operate: bool,
    pub sse_connected: bool,
    pub buffer_observed_ms: alloc::collections::BTreeMap<alloc::string::String, u64>,
    pub selection: crate::pick::SelectionSet,
    pub cursor_run_outcome: Option<crate::policy::RunOutcome>,
    pub pending_mutation: Option<crate::policy::PendingMutation>,
    pub next_request_seq: u64,
    pub drafts: alloc::collections::BTreeMap<alloc::string::String, alloc::string::String>,
    pub dock: crate::geom::Layer1Dock,
    pub overlay: crate::geom::Layer2Overlay,
    pub jump_history: alloc::vec::Vec<(crate::locator::Perspective, crate::locator::BufferUri)>,
    pub jump_index: usize,
    pub last_blocked: Option<crate::policy::MutationBlockReason>,
    pub receipt_ledger: crate::policy::BatchReceiptLedger,
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self::new(1280)
    }
}

impl WorkspaceState {
    /// Initialize a clean workspace sized for `width_px` (defaults to `1:Cockpit`).
    #[must_use]
    pub fn new(width_px: u16) -> Self {
        let viewport_tier = crate::geom::ViewportTier::from_width_px(width_px);
        let perspective = crate::locator::Perspective::Cockpit;
        let layout = crate::geom::SplitTree::for_perspective(perspective, viewport_tier);
        let initial_buf = perspective.default_buffer();
        Self {
            perspective,
            viewport_tier,
            mode: crate::bindings::Mode::Normal,
            pending_chord: None,
            layout,
            focused_pane: crate::geom::PaneId(1),
            zoomed_pane: None,
            next_pane_id: 5,
            can_operate: false,
            sse_connected: false,
            buffer_observed_ms: alloc::collections::BTreeMap::new(),
            selection: crate::pick::SelectionSet::default(),
            cursor_run_outcome: None,
            pending_mutation: None,
            next_request_seq: 1,
            drafts: alloc::collections::BTreeMap::new(),
            dock: crate::geom::Layer1Dock::None,
            overlay: crate::geom::Layer2Overlay::None,
            jump_history: alloc::vec![(perspective, initial_buf)],
            jump_index: 0,
            last_blocked: None,
            receipt_ledger: crate::policy::BatchReceiptLedger::default(),
        }
    }

    /// Return the currently focused buffer URI, falling back to perspective default.
    #[must_use]
    pub fn active_buffer(&self) -> crate::locator::BufferUri {
        self.layout
            .find(self.focused_pane)
            .and_then(|pane| pane.active_buffer().cloned())
            .unwrap_or_else(|| self.perspective.default_buffer())
    }

    /// Per-buffer freshness guard for the currently focused buffer.
    #[must_use]
    pub fn active_freshness(&self) -> crate::policy::FreshnessGuard {
        let key = self.active_buffer().to_uri_string();
        crate::policy::FreshnessGuard {
            observed_at_ms: self.buffer_observed_ms.get(&key).copied(),
            sse_connected: self.sse_connected,
        }
    }

    /// Project the current pure state into a renderer-agnostic [`crate::geom::WorkspaceFrame`].
    #[must_use]
    pub fn frame(&self) -> crate::geom::WorkspaceFrame {
        let primary_kind = self.selection.primary.as_ref().map(|r| r.kind);
        let is_multi = self.selection.selected.len() >= 2;
        let which_key = self
            .pending_chord
            .map(crate::bindings::which_key_entries)
            .unwrap_or_default();
        let pane_header_px = if self.viewport_tier == crate::geom::ViewportTier::Phone {
            crate::geom::TOUCH_TARGET_PX
        } else {
            crate::geom::PANE_HEADER_PX
        };
        crate::geom::WorkspaceFrame {
            perspective: self.perspective,
            viewport_tier: self.viewport_tier,
            mode: self.mode,
            focused_pane: self.focused_pane,
            zoomed_pane: self.zoomed_pane,
            active_focus_border: crate::geom::TokenRole::FocusInkBorder,
            active_focus_header: crate::geom::TokenRole::FocusHeaderInverted,
            top_strip_px: crate::geom::TOP_STRIP_PX,
            modeline_px: crate::geom::MODELINE_PX,
            pane_header_px,
            modeline_hints: crate::bindings::modeline_hints(primary_kind, is_multi),
            which_key,
            dock: self.dock.clone(),
            overlay: self.overlay.clone(),
        }
    }

    /// Deterministic pure state transition `(self, event, now_ms) -> Vec<UiEffect>`.
    pub fn reduce(
        &mut self,
        event: UiEvent,
        now_ms: u64,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        self.last_blocked = None;
        match event {
            UiEvent::Resize { width_px } => {
                let next_tier = crate::geom::ViewportTier::from_width_px(width_px);
                if next_tier != self.viewport_tier {
                    self.viewport_tier = next_tier;
                    self.layout =
                        crate::geom::SplitTree::for_perspective(self.perspective, next_tier);
                    self.focused_pane = crate::geom::PaneId(1);
                    self.zoomed_pane = None;
                }
                alloc::vec::Vec::new()
            }
            UiEvent::SetOperatorAuthority { can_operate } => {
                self.can_operate = can_operate;
                alloc::vec::Vec::new()
            }
            UiEvent::SseStatusChanged { connected } => {
                self.sse_connected = connected;
                alloc::vec::Vec::new()
            }
            UiEvent::BufferObserved {
                uri,
                observed_at_ms,
            } => {
                self.buffer_observed_ms
                    .insert(uri.to_uri_string(), observed_at_ms);
                alloc::vec::Vec::new()
            }
            UiEvent::CursorChanged {
                target,
                run_outcome,
            } => {
                self.selection.set_primary(target);
                self.cursor_run_outcome = run_outcome;
                alloc::vec::Vec::new()
            }
            UiEvent::MutationSettled {
                request_id,
                target_id,
                fence,
                status,
            } => self.handle_mutation_settled(request_id, target_id, fence, status),
            UiEvent::RestoreFromQuery { query } => {
                if let Ok((perspective, uri)) = crate::locator::BufferUri::from_query_string(&query)
                {
                    self.perspective = perspective;
                    self.layout =
                        crate::geom::SplitTree::for_perspective(perspective, self.viewport_tier);
                    self.focused_pane = crate::geom::PaneId(1);
                    if let Some(pane) = self.layout.find_mut(crate::geom::PaneId(1)) {
                        pane.tabs = alloc::vec![uri.clone()];
                        pane.active_tab = 0;
                    }
                    self.record_jump(perspective, uri);
                }
                alloc::vec::Vec::new()
            }
            UiEvent::Key(key_event) => self.handle_key(key_event, now_ms),
        }
    }

    fn handle_mutation_settled(
        &mut self,
        request_id: alloc::string::String,
        target_id: alloc::string::String,
        fence: Option<u64>,
        status: crate::policy::ReceiptStatus,
    ) -> alloc::vec::Vec<crate::engine::UiEffect> {
        let mut effects = alloc::vec::Vec::new();
        if let Some(pending) = &self.pending_mutation
            && pending.request_id == request_id
        {
            self.pending_mutation = None;
        }
        let is_succeeded = matches!(status, crate::policy::ReceiptStatus::Succeeded);
        self.receipt_ledger.record(crate::policy::BatchReceipt {
            target_id: target_id.clone(),
            fence,
            status,
        });
        if is_succeeded {
            effects.push(crate::engine::UiEffect::AdvanceCursorAfterSuccess { target_id });
        } else {
            self.dock = crate::geom::Layer1Dock::BatchReceipts {
                ledger: self.receipt_ledger.clone(),
            };
        }
        effects
    }
}
