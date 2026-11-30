use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CiCheck {
    pub name: String,
    pub kind: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_digest: Option<String>,
}

/// Canonical engine evidence, never request-body evidence. Latest exact-source run wins.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CiFact {
    pub project: String,
    pub repository: String,
    pub revision: String,
    pub run_id: String,
    pub ordinal: u64,
    pub success: bool,
    pub full_run: bool,
    pub clean: bool,
    /// Scope identity of the run's project when it is scoped (monorepo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_identity: Option<String>,
    /// The run reached a terminal outcome; `false` means still pending.
    #[serde(default = "terminal_default")]
    pub terminal: bool,
    /// Untrusted pull-request run gate projection; absent for trusted runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untrusted: Option<crate::untrusted::UntrustedSummary>,
    /// Typed checks observed for this exact CI run; omitted when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CiCheck>,
}

fn terminal_default() -> bool {
    true
}

impl CiFact {
    // r[impl kiln.untrusted.review]
    /// A successful run satisfies required CI; an untrusted one only for its
    /// exact approved commit and only when its reviewed policy says so.
    #[must_use]
    pub fn satisfies_required(&self) -> bool {
        self.success
            && self.untrusted.as_ref().is_none_or(|untrusted| {
                untrusted.counts_for_required_ci
                    && untrusted.approved_commit.as_deref() == Some(self.revision.as_str())
                    && untrusted.source_commit == self.revision
            })
    }
}
