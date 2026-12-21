//! Pure `#![no_std]` + `alloc` multi-user identity, fine-grained RBAC,
//! pane floor-control leases, and live presence tracking for Kiln Fleet.
//!
//! All state transitions here are deterministic and clock-injected (`now_ms`);
//! imperative shells own HTTP auth extraction, tailnet identity lookup, SSE
//! fanout, and persistence.

use alloc::string::ToString;

#[cfg(test)]
mod leasetests;
mod ledger;
mod query;
#[cfg(test)]
mod tests;

pub use self::ledger::PaneLeaseRegistry;

/// Default pane control lease duration in milliseconds (5 minutes).
pub const DEFAULT_PANE_LEASE_MS: u64 = 300_000;
/// Maximum pane control lease duration in milliseconds (30 minutes).
pub const MAX_PANE_LEASE_MS: u64 = 1_800_000;
/// Observer and presence heartbeat TTL in milliseconds (30 seconds).
pub const OBSERVER_TTL_MS: u64 = 30_000;
/// Maximum number of `(machine, pane_id)` entries tracked simultaneously.
pub const MAX_TRACKED_PANES: usize = 512;
/// Maximum number of concurrent observers tracked per pane.
pub const MAX_OBSERVERS_PER_PANE: usize = 64;
/// Maximum number of explicit presence heartbeat records tracked simultaneously.
pub const MAX_PRESENCE_ENTRIES: usize = 512;

const _: () = {
    assert!(DEFAULT_PANE_LEASE_MS > 0);
    assert!(DEFAULT_PANE_LEASE_MS <= MAX_PANE_LEASE_MS);
    assert!(OBSERVER_TTL_MS > 0);
    assert!(MAX_TRACKED_PANES > 0);
    assert!(MAX_OBSERVERS_PER_PANE > 0);
    assert!(MAX_PRESENCE_ENTRIES > 0);
};

/// Authenticated caller identity with role and optional repository scope list.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PrincipalIdentity {
    pub machine: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub user_login: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub token_id: Option<alloc::string::String>,
    pub role: crate::tokens::TokenRole,
    #[serde(default = "crate::support::vec")]
    pub allowed_repos: alloc::vec::Vec<alloc::string::String>,
}

impl PrincipalIdentity {
    /// Human-readable canonical principal name.
    ///
    /// Prefers non-empty `user_login`, else `token:<token_id>`, else `machine`.
    #[must_use]
    pub fn display_name(&self) -> alloc::string::String {
        if let Some(login) = self
            .user_login
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return login.to_string();
        }
        if let Some(token) = self
            .token_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return alloc::format!("token:{token}");
        }
        self.machine.clone()
    }

    /// Return `true` when this caller holds [`crate::tokens::TokenRole::Admin`].
    #[must_use]
    pub const fn is_admin(&self) -> bool {
        matches!(self.role, crate::tokens::TokenRole::Admin)
    }

    /// Authorize `action` on optional `repo` against this principal's role and
    /// `allowed_repos`.
    ///
    /// - [`crate::tokens::TokenRole::Admin`] allows all actions across all repositories.
    /// - Non-admin callers must hold a role that permits `action`, and when
    ///   `repo` is `Some` and `allowed_repos` is non-empty, `repo` must match
    ///   at least one pattern (`"*"`, `owner/*`, or exact case-insensitive
    ///   match).
    ///
    /// # Errors
    /// Returns an explanatory diagnostic when the role lacks `action` or the
    /// repository falls outside `allowed_repos`.
    pub fn authorize(
        &self,
        action: crate::tokens::ApiTokenAction,
        repo: Option<&str>,
    ) -> Result<(), alloc::string::String> {
        if !crate::tokens::role_permits(self.role, action) {
            return Err(alloc::format!(
                "principal `{}` with role `{:?}` is not permitted to perform `{:?}`",
                self.display_name(),
                self.role,
                action
            ));
        }
        if self.is_admin() {
            return Ok(());
        }
        if let Some(repo_name) = repo
            && (self.token_id.is_some() || !self.allowed_repos.is_empty())
        {
            let trimmed = repo_name.trim();
            let is_permitted = !trimmed.is_empty()
                && self
                    .allowed_repos
                    .iter()
                    .any(|pattern| allowed_repo_matches(trimmed, pattern));
            if !is_permitted {
                return Err(alloc::format!(
                    "principal `{}` is not authorized for repository `{repo_name}`",
                    self.display_name()
                ));
            }
        }
        Ok(())
    }

    /// Project this identity and its role-derived capability flags into a
    /// [`crate::wire_types::CallerWhoamiDto`] for `GET /v1/whoami`.
    #[must_use]
    pub fn to_whoami_dto(&self) -> crate::wire_types::CallerWhoamiDto {
        crate::wire_types::CallerWhoamiDto {
            principal: self.display_name(),
            machine: self.machine.clone(),
            user_login: self.user_login.clone(),
            token_id: self.token_id.clone(),
            role: self.role,
            allowed_repos: self.allowed_repos.clone(),
            can_mutate_work: crate::tokens::role_permits(
                self.role,
                crate::tokens::ApiTokenAction::WorkMutate,
            ),
            can_write_cairn: crate::tokens::role_permits(
                self.role,
                crate::tokens::ApiTokenAction::CairnWrite,
            ),
            can_manage_projects: crate::tokens::role_permits(
                self.role,
                crate::tokens::ApiTokenAction::ProjectManage,
            ),
            can_control_panes: crate::tokens::role_permits(
                self.role,
                crate::tokens::ApiTokenAction::PaneControl,
            ),
            is_admin: self.is_admin(),
        }
    }
}

fn allowed_repo_matches(repo: &str, pattern: &str) -> bool {
    let pat = pattern.trim();
    if pat.is_empty() {
        return false;
    }
    pat == "*" || pat.eq_ignore_ascii_case(repo) || crate::tokens::repo_matches_scope(repo, pat)
}

/// Active exclusive floor-control lease on one terminal pane.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PaneLease {
    pub holder: alloc::string::String,
    pub machine_of_holder: alloc::string::String,
    pub fence: u64,
    pub acquired_ms: u64,
    pub expires_ms: u64,
}

/// Typed request input for [`PaneLeaseRegistry::acquire`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PaneLeaseAcquireInput<'a> {
    pub machine: &'a str,
    pub pane_id: &'a str,
    pub principal: &'a str,
    pub holder_machine: &'a str,
    pub ttl_ms: Option<u64>,
    pub force_admin: bool,
    pub now_ms: u64,
}

/// Conflict returned when a caller attempts to acquire, control, or release a
/// pane currently leased by another active principal (or when tracked capacity
/// is exhausted).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PaneControlConflict {
    pub machine: alloc::string::String,
    pub pane_id: alloc::string::String,
    pub holder: alloc::string::String,
    pub holder_machine: alloc::string::String,
    pub fence: u64,
    pub expires_ms: u64,
    #[serde(default = "crate::support::false_flag")]
    pub capacity_exhausted: bool,
}

impl PaneControlConflict {
    /// Human-readable conflict description for HTTP 409 responses and logs.
    #[must_use]
    pub fn message(&self) -> alloc::string::String {
        alloc::format!("{self}")
    }
}

impl core::fmt::Display for PaneControlConflict {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.capacity_exhausted {
            write!(
                f,
                "pane lease registry is at maximum tracked capacity ({MAX_TRACKED_PANES}) for `{}/{}`",
                self.machine, self.pane_id
            )
        } else {
            write!(
                f,
                "pane `{}/{}` is controlled by `{}` until {} (fence {})",
                self.machine, self.pane_id, self.holder, self.expires_ms, self.fence
            )
        }
    }
}
