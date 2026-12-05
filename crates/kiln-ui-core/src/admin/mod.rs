//! Pure `no_std + alloc` read-only control-plane DTOs and JSON projections for the
//! five `nixbot`/`root` operator surfaces:
//! - Scoped API tokens (`GET /v1/tokens`)
//! - Untrusted PR approvals (`GET /v1/approvals/pending`)
//! - Self-healing remediation dry-run plans (`POST /v1/remediate/plan`)
//! - OIDC/UCAN workload identity discovery & JWKS (`/.well-known/openid-configuration`, `/.well-known/jwks.json`)
//!
//! Security invariant: UI projections NEVER store plaintext bearer tokens,
//! signing keys, or raw BLAKE3 token digests.

#[cfg(test)]
pub(crate) mod decode;
#[cfg(test)]
mod encode;
#[cfg(test)]
pub(crate) mod harness;
mod ingest;
#[cfg(test)]
mod tests;

pub use self::ingest::{
    parse_approvals_json, parse_remediation_decision_json, parse_tokens_json,
    parse_workload_identity_json,
};

/// Read-only projection of one scoped API token (`GET /v1/tokens`).
///
/// Deliberately omits plaintext secrets and BLAKE3 digests so UI state never holds secret material.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ApiTokenSummary {
    pub token_id: alloc::string::String,
    pub label: alloc::string::String,
    pub owner: alloc::string::String,
    pub role: alloc::string::String,
    #[serde(default = "crate::defaults::empty_vec")]
    pub allowed_repos: alloc::vec::Vec<alloc::string::String>,
    pub created_ms: u64,
    pub expires_ms: u64,
    #[serde(default = "crate::defaults::none")]
    pub revoked_at_ms: Option<u64>,
}

impl ApiTokenSummary {
    /// Returns `true` when this token has been revoked.
    #[must_use]
    pub const fn is_revoked(&self) -> bool {
        self.revoked_at_ms.is_some()
    }

    /// Returns `true` when this token is unrevoked and unexpired at `now_ms`.
    #[must_use]
    pub const fn is_active_at(&self, now_ms: u64) -> bool {
        !self.is_revoked() && now_ms < self.expires_ms
    }

    /// Returns `true` when `filter` matches this token's id, label, owner, role, or any allowed repo.
    #[must_use]
    pub fn matches(&self, filter: &str) -> bool {
        crate::radar::matches_filter(&self.token_id, filter)
            || crate::radar::matches_filter(&self.label, filter)
            || crate::radar::matches_filter(&self.owner, filter)
            || crate::radar::matches_filter(&self.role, filter)
            || self
                .allowed_repos
                .iter()
                .any(|repo| crate::radar::matches_filter(repo, filter))
    }
}

/// Read-only projection of a candidate-bound untrusted PR approval (`GET /v1/approvals/pending`).
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PrApprovalSummary {
    pub approval_id: alloc::string::String,
    pub repository: alloc::string::String,
    pub pull_request_number: u64,
    pub candidate_id: alloc::string::String,
    pub revision: alloc::string::String,
    pub author: alloc::string::String,
    pub status: alloc::string::String,
    #[serde(default = "crate::defaults::none")]
    pub decided_by: Option<alloc::string::String>,
    #[serde(default = "crate::defaults::none")]
    pub reason: Option<alloc::string::String>,
}

impl PrApprovalSummary {
    /// Returns `true` when this PR approval is awaiting an operator decision.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.status == "pending"
    }

    /// Returns `true` when `filter` matches this approval's identifiers, repo, author, or status.
    #[must_use]
    pub fn matches(&self, filter: &str) -> bool {
        crate::radar::matches_filter(&self.approval_id, filter)
            || crate::radar::matches_filter(&self.repository, filter)
            || crate::radar::matches_filter(&self.candidate_id, filter)
            || crate::radar::matches_filter(&self.revision, filter)
            || crate::radar::matches_filter(&self.author, filter)
            || crate::radar::matches_filter(&self.status, filter)
    }
}

/// Read-only projection of one self-healing CI remediation decision (`POST /v1/remediate/plan`).
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RemediationSummary {
    pub fingerprint: alloc::string::String,
    pub repository: alloc::string::String,
    pub branch: alloc::string::String,
    pub action_kind: alloc::string::String,
    pub reason: alloc::string::String,
    pub attempt_number: u32,
}

impl RemediationSummary {
    /// Returns `true` when this remediation plan escalated to a human operator.
    #[must_use]
    pub fn is_escalated(&self) -> bool {
        self.action_kind == "escalate_operator"
    }

    /// Returns `true` when `filter` matches this remediation's fingerprint, repo, branch, action, or reason.
    #[must_use]
    pub fn matches(&self, filter: &str) -> bool {
        crate::radar::matches_filter(&self.fingerprint, filter)
            || crate::radar::matches_filter(&self.repository, filter)
            || crate::radar::matches_filter(&self.branch, filter)
            || crate::radar::matches_filter(&self.action_kind, filter)
            || crate::radar::matches_filter(&self.reason, filter)
    }
}

/// Read-only projection of OIDC/UCAN workload identity discovery & JWKS metadata.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WorkloadIdentitySummary {
    pub issuer: alloc::string::String,
    pub active_kid: alloc::string::String,
    pub key_count: usize,
    #[serde(default = "crate::defaults::empty_vec")]
    pub allowed_audiences: alloc::vec::Vec<alloc::string::String>,
}

impl WorkloadIdentitySummary {
    /// Returns `true` when discovery issuer and at least one signing key are published.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        !self.issuer.is_empty() && !self.active_kid.is_empty() && self.key_count > 0
    }

    /// Returns `true` when `audience` appears in `allowed_audiences`.
    #[must_use]
    pub fn allows_audience(&self, audience: &str) -> bool {
        self.allowed_audiences.iter().any(|item| item == audience)
    }
}

/// Combined read-only control-plane projection for the `nixbot`/`root` operator views.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ControlPlaneProjection {
    #[serde(default = "crate::defaults::empty_vec")]
    pub tokens: alloc::vec::Vec<ApiTokenSummary>,
    #[serde(default = "crate::defaults::empty_vec")]
    pub approvals: alloc::vec::Vec<PrApprovalSummary>,
    #[serde(default = "crate::defaults::empty_vec")]
    pub remediations: alloc::vec::Vec<RemediationSummary>,
    #[serde(default = "crate::defaults::none")]
    pub workload_identity: Option<WorkloadIdentitySummary>,
}

impl ControlPlaneProjection {
    /// Return tokens matching `filter`.
    #[must_use]
    pub fn filtered_tokens(&self, filter: &str) -> alloc::vec::Vec<&ApiTokenSummary> {
        self.tokens.iter().filter(|t| t.matches(filter)).collect()
    }

    /// Return count of active (unrevoked and unexpired) tokens at `now_ms`.
    #[must_use]
    pub fn active_token_count(&self, now_ms: u64) -> u32 {
        let mut count = 0u32;
        for token in &self.tokens {
            if token.is_active_at(now_ms) {
                count = count.saturating_add(1);
            }
        }
        count
    }

    /// Return approvals currently in `pending` state.
    #[must_use]
    pub fn pending_approvals(&self) -> alloc::vec::Vec<&PrApprovalSummary> {
        self.approvals.iter().filter(|a| a.is_pending()).collect()
    }

    /// Return approvals matching `filter`.
    #[must_use]
    pub fn filtered_approvals(&self, filter: &str) -> alloc::vec::Vec<&PrApprovalSummary> {
        self.approvals
            .iter()
            .filter(|a| a.matches(filter))
            .collect()
    }

    /// Return remediations matching `filter`.
    #[must_use]
    pub fn filtered_remediations(&self, filter: &str) -> alloc::vec::Vec<&RemediationSummary> {
        self.remediations
            .iter()
            .filter(|r| r.matches(filter))
            .collect()
    }
}
