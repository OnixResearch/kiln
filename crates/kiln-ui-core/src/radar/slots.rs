//! Normalized Herdr terminal pane row and attention ordering contract.

/// Normalized Herdr terminal pane row parsed from `/v1/machines/<host>/windows`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PaneSnapshot {
    pub machine: alloc::string::String,
    pub pane_id: alloc::string::String,
    pub title: alloc::string::String,
    pub command: alloc::string::String,
    #[serde(default = "crate::defaults::none")]
    pub workspace_id: Option<alloc::string::String>,
    #[serde(default = "crate::defaults::none")]
    pub tab_id: Option<alloc::string::String>,
    #[serde(default = "crate::defaults::none")]
    pub agent_status: Option<alloc::string::String>,
    #[serde(default = "crate::defaults::none")]
    pub agent: Option<alloc::string::String>,
    #[serde(default = "crate::defaults::none")]
    pub pane_label: Option<alloc::string::String>,
    #[serde(default = "crate::defaults::none")]
    pub cwd: Option<alloc::string::String>,
    #[serde(default = "crate::defaults::false_flag")]
    pub focused: bool,
    #[serde(default = "crate::defaults::none")]
    pub seen: Option<bool>,
    #[serde(default = "crate::defaults::none")]
    pub terminal_title_stripped: Option<alloc::string::String>,
    #[serde(default = "crate::defaults::none")]
    pub scroll_offset_from_bottom: Option<u32>,
    #[serde(default = "crate::defaults::none")]
    pub scroll_max_offset: Option<u32>,
    #[serde(default = "crate::defaults::none")]
    pub viewport_rows: Option<u16>,
}

/// Map Herdr pane status (`blocked`/`working`/`done`/`idle`/`unknown`) and
/// optional `seen` flag to Herdr's canonical `(dot, label)` status pair.
#[must_use]
pub fn herdr_state_dot_and_label(
    agent_status: Option<&str>,
    seen: Option<bool>,
) -> (&'static str, &'static str) {
    let Some(status) = agent_status.map(str::trim) else {
        return ("·", "idle");
    };
    if status.eq_ignore_ascii_case("blocked") {
        return ("●", "blocked");
    }
    if status.eq_ignore_ascii_case("working") {
        return ("●", "working");
    }
    if status.eq_ignore_ascii_case("done") {
        return ("●", "done");
    }
    if status.eq_ignore_ascii_case("idle") {
        return if seen == Some(false) {
            ("●", "done")
        } else {
            ("○", "idle")
        };
    }
    ("·", "idle")
}

/// Map Herdr pane status and optional `seen` flag to ascending attention rank
/// (`blocked -> working -> done -> idle -> shell`).
#[must_use]
pub fn herdr_attention_rank(agent_status: Option<&str>, seen: Option<bool>) -> u8 {
    let Some(status) = agent_status.map(str::trim) else {
        return super::HERDR_ATTENTION_RANK_SHELL;
    };
    if status.eq_ignore_ascii_case("blocked") {
        return super::HERDR_ATTENTION_RANK_BLOCKED;
    }
    if status.eq_ignore_ascii_case("working") {
        return super::HERDR_ATTENTION_RANK_WORKING;
    }
    if status.eq_ignore_ascii_case("done") {
        return super::HERDR_ATTENTION_RANK_DONE;
    }
    if status.eq_ignore_ascii_case("idle") {
        return if seen == Some(false) {
            super::HERDR_ATTENTION_RANK_DONE
        } else {
            super::HERDR_ATTENTION_RANK_IDLE
        };
    }
    super::HERDR_ATTENTION_RANK_SHELL
}

impl PaneSnapshot {
    /// Returns `true` when `filter` matches this pane's host, identifiers,
    /// title, command, status, agent, label, cwd, or stripped terminal title.
    #[must_use]
    pub fn matches(&self, filter: &str) -> bool {
        let has_fixed_match = super::matches_filter(&self.machine, filter)
            || super::matches_filter(&self.pane_id, filter)
            || super::matches_filter(&self.title, filter)
            || super::matches_filter(&self.command, filter);
        if has_fixed_match {
            return true;
        }
        [
            self.workspace_id.as_deref(),
            self.tab_id.as_deref(),
            self.agent_status.as_deref(),
            self.agent.as_deref(),
            self.pane_label.as_deref(),
            self.cwd.as_deref(),
            self.terminal_title_stripped.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|val| super::matches_filter(val, filter))
    }

    /// Herdr canonical `(dot, label)` status indicator for this pane.
    #[must_use]
    pub fn herdr_state_dot_and_label(&self) -> (&'static str, &'static str) {
        herdr_state_dot_and_label(self.agent_status.as_deref(), self.seen)
    }

    /// Herdr attention sort rank (`blocked -> working -> done -> idle -> shell`).
    #[must_use]
    pub fn herdr_attention_rank(&self) -> u8 {
        herdr_attention_rank(self.agent_status.as_deref(), self.seen)
    }
}
