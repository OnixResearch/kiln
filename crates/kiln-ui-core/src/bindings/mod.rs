//! 3-mode Helix/Emacs interaction grammar, browser-safe canonical keymap,
//! live `which-key` menu entries, and Day-1 modeline action hints.

mod dispatch;
mod guide;

pub use self::dispatch::decode_normal_key;
pub use self::guide::{modeline_hints, which_key_entries};

/// Strictly 3 modes (`Esc` unconditionally returns to `Normal` everywhere).
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Navigation, selection, local verbs.
    #[default]
    Normal,
    /// Pinned Layer-1 Steering / Answer / Comment / Filter bar.
    Input,
    /// `:ex` bar, `/` filter, `Space f` fuzzy picker, `Space` which-key, Tier-2b confirm.
    Command,
}

/// Multi-key chord prefix awaiting its second keystroke (always displays live `which-key`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingChord {
    Space,
    SpaceWindow,
    SpacePerspective,
    Goto,
    Prev,
    Next,
    Yank,
}

/// Platform-neutral keyboard input (mapped from DOM `KeyboardEvent` or Ratatui `KeyEvent`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    Char(char),
    Enter,
    Esc,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Backspace,
}

/// Keyboard modifiers.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

/// Normalized key event passed into `WorkspaceState::reduce`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub struct KeyEvent {
    pub key: Key,
    pub mods: Modifiers,
}

impl KeyEvent {
    /// Convenience constructor for a plain character key with no modifiers.
    #[must_use]
    pub const fn char(ch: char) -> Self {
        Self {
            key: Key::Char(ch),
            mods: Modifiers {
                ctrl: false,
                alt: false,
                shift: false,
                meta: false,
            },
        }
    }

    /// Convenience constructor for a non-character key.
    #[must_use]
    pub const fn bare(key: Key) -> Self {
        Self {
            key,
            mods: Modifiers {
                ctrl: false,
                alt: false,
                shift: false,
                meta: false,
            },
        }
    }
}

/// Exact graph cross-jump target (`g <key>`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphTarget {
    Cairn,
    ClaimLease,
    Attempt,
    HerdrPane,
    CiRun,
    JjDiff,
    MergeQueue,
    Machine,
    Swarm,
    CausalPrev,
    CausalNext,
}

/// Semantic prev/next target (`[` / `]`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticJump {
    Escalation,
    FailureOrHunk,
    ExpiringClaim,
    OpenDecision,
    SwarmSeq,
}

/// Window / split action (`Space w <key>`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowAction {
    SplitVertical,
    SplitHorizontal,
    FocusLeft,
    FocusDown,
    FocusUp,
    FocusRight,
    FocusIndex(u8),
    FocusNext,
    FocusPrev,
    ToggleZoom,
    ClosePane,
    Equalize,
}

/// Decoded high-level command produced by the canonical keymap.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyCommand {
    ReturnNormal,
    StartChord(PendingChord),
    SwitchPerspective(crate::locator::Perspective),
    MoveDown,
    MoveUp,
    MoveLeft,
    MoveRight,
    InspectAdjacent,
    InspectNewSplit,
    JumpBack,
    JumpForward,
    Window(WindowAction),
    SemanticPrev(SemanticJump),
    SemanticNext(SemanticJump),
    GraphJump(GraphTarget),
    SelectToggle,
    SelectRange,
    SelectAllFiltered,
    SelectCollapse,
    OpenFuzzyPicker,
    OpenBufferList,
    OpenActionMenu,
    OpenHelp,
    OpenExBar,
    OpenFilterBar,
    InvokeVerb(crate::policy::Verb),
    ConfirmYes,
    NoOp,
}

/// One row displayed in the live `Space` which-key overlay or Modeline top-3 hint bar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HintEntry {
    pub key: &'static str,
    pub label: &'static str,
}
