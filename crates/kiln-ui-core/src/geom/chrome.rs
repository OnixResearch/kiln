//! 3-layer spatial chrome (`Layer1Dock`, `Layer2Overlay`) and `WorkspaceFrame` visual IR.

/// Steering dock target badge mode (single-target only; never blind broadcast).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SteeringMode {
    PromptAgent {
        machine: alloc::string::String,
        target_id: alloc::string::String,
    },
    AnswerDecision {
        decision_id: alloc::string::String,
        target_id: alloc::string::String,
    },
    CommentReview {
        change_id: alloc::string::String,
    },
}

/// Layer-1 contextual bottom dock (mutually exclusive — at most 1 active above the Modeline).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "dock", rename_all = "snake_case")]
pub enum Layer1Dock {
    None,
    SteeringBar {
        target: SteeringMode,
        draft: alloc::string::String,
    },
    Tier2bConfirm {
        verb: crate::policy::Verb,
        summary: alloc::string::String,
        target_ids: alloc::vec::Vec<alloc::string::String>,
    },
    BatchReceipts {
        ledger: crate::policy::BatchReceiptLedger,
    },
    CommandBar {
        input: alloc::string::String,
    },
    FilterBar {
        query: alloc::string::String,
    },
}

/// Layer-2 transient floating overlay (renders with `6px 6px 0` hard offset shadow).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "overlay", rename_all = "snake_case")]
pub enum Layer2Overlay {
    None,
    WhichKey {
        chord: crate::bindings::PendingChord,
    },
    FuzzyPicker {
        query: alloc::string::String,
    },
    ActionMenu,
    Help,
    Tier3DestructiveGuard {
        verb: crate::policy::Verb,
        target_id: alloc::string::String,
        fence: Option<u64>,
        cli_command: alloc::string::String,
        reason: alloc::string::String,
        stale_shifted: bool,
    },
}

/// Deterministic render frame projected by pure `kiln-ui-core` for Browser WASM or Ratatui TUI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceFrame {
    pub perspective: crate::locator::Perspective,
    pub viewport_tier: super::ViewportTier,
    pub mode: crate::bindings::Mode,
    pub focused_pane: super::PaneId,
    pub zoomed_pane: Option<super::PaneId>,
    pub active_focus_border: super::TokenRole,
    pub active_focus_header: super::TokenRole,
    pub top_strip_px: u16,
    pub modeline_px: u16,
    pub pane_header_px: u16,
    pub modeline_hints: alloc::vec::Vec<crate::bindings::HintEntry>,
    pub which_key: alloc::vec::Vec<crate::bindings::HintEntry>,
    pub dock: Layer1Dock,
    pub overlay: Layer2Overlay,
}
