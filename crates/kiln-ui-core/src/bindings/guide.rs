//! Static `which-key` overlay entries and Day-1 contextual modeline hints.

const fn entry(key: &'static str, label: &'static str) -> super::HintEntry {
    super::HintEntry { key, label }
}

const SPACE_ENTRIES: &[super::HintEntry] = &[
    entry("f", "fuzzy picker"),
    entry("a", "all actions"),
    entry("w", "splits & zoom"),
    entry("p", "perspectives"),
    entry("b", "open buffers"),
    entry("?", "pane help"),
];

const WINDOW_ENTRIES: &[super::HintEntry] = &[
    entry("v", "vertical split"),
    entry("s", "horizontal split"),
    entry("h/j/k/l", "focus pane"),
    entry("z", "zoom toggle"),
    entry("q", "close pane"),
    entry("=", "equalize"),
];

const PERSPECTIVE_ENTRIES: &[super::HintEntry] = &[
    entry("1", "Cockpit"),
    entry("2", "Agent Mosaic"),
    entry("3", "Review & jj"),
    entry("4", "CI & Fleet"),
];

const GOTO_ENTRIES: &[super::HintEntry] = &[
    entry("c", "Cairn spec"),
    entry("l", "claim/lease"),
    entry("a", "attempt"),
    entry("p", "Herdr pane"),
    entry("r", "CI run"),
    entry("d", "jj diff"),
    entry("q", "merge queue"),
    entry("m", "machine"),
    entry("s", "swarm board"),
    entry("[ / ]", "causal spine"),
];

const SEMANTIC_ENTRIES: &[super::HintEntry] = &[
    entry("e", "escalation"),
    entry("f", "failure / hunk"),
    entry("c", "expiring claim"),
    entry("d", "open decision"),
    entry("s", "swarm seq"),
];

const YANK_ENTRIES: &[super::HintEntry] = &[
    entry("i", "BLAKE3 / fence"),
    entry("u", "canonical URL"),
    entry("a", "herdr attach"),
    entry("c", "CLI command"),
];

const MULTI_SELECT_HINTS: &[super::HintEntry] = &[
    entry("r", "renew +30m"),
    entry("p", "probe"),
    entry("o", "open splits"),
    entry(",", "clear sel"),
];

const DECISION_HINTS: &[super::HintEntry] = &[
    entry("i", "answer"),
    entry("g p", "Herdr pane"),
    entry("Space a", "all actions"),
];

const CLAIM_HINTS: &[super::HintEntry] = &[
    entry("r", "+30m"),
    entry("R", "+60m"),
    entry("D", "release"),
];

const ATTEMPT_HINTS: &[super::HintEntry] = &[
    entry("i", "prompt"),
    entry("n", "nudge"),
    entry("C", "interrupt"),
];

const CI_RUN_HINTS: &[super::HintEntry] = &[
    entry("r", "rerun"),
    entry(">", "pipe to agent"),
    entry("p", "reconcile"),
];

const JJ_CHANGE_HINTS: &[super::HintEntry] = &[
    entry("c", "comment"),
    entry("v", "verdict"),
    entry("q", "enqueue MQ"),
];

const MACHINE_HINTS: &[super::HintEntry] = &[
    entry("g p", "Herdr panes"),
    entry("Space a", "drain / ops"),
    entry("z", "zoom"),
];

const DEFAULT_HINTS: &[super::HintEntry] = &[
    entry("Space f", "picker"),
    entry("Space a", "actions"),
    entry("?", "keys"),
];

/// Live `which-key` popup entries for any pending chord.
#[must_use]
pub fn which_key_entries(chord: super::PendingChord) -> alloc::vec::Vec<super::HintEntry> {
    let slice = match chord {
        super::PendingChord::Space => SPACE_ENTRIES,
        super::PendingChord::SpaceWindow => WINDOW_ENTRIES,
        super::PendingChord::SpacePerspective => PERSPECTIVE_ENTRIES,
        super::PendingChord::Goto => GOTO_ENTRIES,
        super::PendingChord::Prev | super::PendingChord::Next => SEMANTIC_ENTRIES,
        super::PendingChord::Yank => YANK_ENTRIES,
    };
    slice.to_vec()
}

/// Top 3 contextual single-key hints echoed permanently in the 28px Modeline for Day-1 zero memorization.
#[must_use]
pub fn modeline_hints(
    kind: Option<crate::locator::ObjectKind>,
    multi_select: bool,
) -> alloc::vec::Vec<super::HintEntry> {
    if multi_select {
        return MULTI_SELECT_HINTS.to_vec();
    }
    let slice = match kind {
        Some(crate::locator::ObjectKind::Decision) => DECISION_HINTS,
        Some(crate::locator::ObjectKind::Claim) => CLAIM_HINTS,
        Some(crate::locator::ObjectKind::Attempt | crate::locator::ObjectKind::HerdrPane) => {
            ATTEMPT_HINTS
        }
        Some(crate::locator::ObjectKind::CiRun) => CI_RUN_HINTS,
        Some(crate::locator::ObjectKind::JjChange) => JJ_CHANGE_HINTS,
        Some(crate::locator::ObjectKind::Machine) => MACHINE_HINTS,
        Some(
            crate::locator::ObjectKind::Escalation
            | crate::locator::ObjectKind::CairnChange
            | crate::locator::ObjectKind::Repository
            | crate::locator::ObjectKind::Swarm,
        )
        | None => DEFAULT_HINTS,
    };
    slice.to_vec()
}
