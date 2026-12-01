//! Pure `#![no_std]` + `alloc` multi-user identity, fine-grained RBAC,
//! pane floor-control leases, and live presence tracking for Kiln Fleet.
//!
//! All state transitions here are deterministic and clock-injected (`now_ms`);
//! imperative shells own HTTP auth extraction, tailnet identity lookup, SSE
//! fanout, and persistence.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use serde::{Deserialize, Serialize};

use crate::tokens::{ApiTokenAction, TokenRole, repo_matches_scope, role_permits};
use crate::wire_types::{
    CallerWhoamiDto, PaneControlStateDto, PresenceEntryDto, PresenceHeartbeatRequest,
};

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
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PrincipalIdentity {
    pub machine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_id: Option<String>,
    pub role: TokenRole,
    #[serde(default)]
    pub allowed_repos: Vec<String>,
}

impl PrincipalIdentity {
    /// Human-readable canonical principal name.
    ///
    /// Prefers non-empty `user_login`, else `token:<token_id>`, else `machine`.
    #[must_use]
    pub fn display_name(&self) -> String {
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
            return format!("token:{token}");
        }
        self.machine.clone()
    }

    /// Return `true` when this caller holds [`TokenRole::Admin`].
    #[must_use]
    pub const fn is_admin(&self) -> bool {
        matches!(self.role, TokenRole::Admin)
    }

    /// Authorize `action` on optional `repo` against this principal's role and
    /// `allowed_repos`.
    ///
    /// - [`TokenRole::Admin`] allows all actions across all repositories.
    /// - Non-admin callers must hold a role that permits `action`, and when
    ///   `repo` is `Some` and `allowed_repos` is non-empty, `repo` must match
    ///   at least one pattern (`"*"`, `owner/*`, or exact case-insensitive
    ///   match).
    ///
    /// # Errors
    /// Returns an explanatory diagnostic when the role lacks `action` or the
    /// repository falls outside `allowed_repos`.
    pub fn authorize(&self, action: ApiTokenAction, repo: Option<&str>) -> Result<(), String> {
        if !role_permits(self.role, action) {
            return Err(format!(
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
            && !self.allowed_repos.is_empty()
        {
            let trimmed = repo_name.trim();
            let permitted = !trimmed.is_empty()
                && self
                    .allowed_repos
                    .iter()
                    .any(|pattern| allowed_repo_matches(trimmed, pattern));
            if !permitted {
                return Err(format!(
                    "principal `{}` is not authorized for repository `{repo_name}`",
                    self.display_name()
                ));
            }
        }
        Ok(())
    }

    /// Project this identity and its role-derived capability flags into a
    /// [`CallerWhoamiDto`] for `GET /v1/whoami`.
    #[must_use]
    pub fn to_whoami_dto(&self) -> CallerWhoamiDto {
        CallerWhoamiDto {
            principal: self.display_name(),
            machine: self.machine.clone(),
            user_login: self.user_login.clone(),
            token_id: self.token_id.clone(),
            role: self.role,
            allowed_repos: self.allowed_repos.clone(),
            can_mutate_work: role_permits(self.role, ApiTokenAction::WorkMutate),
            can_write_cairn: role_permits(self.role, ApiTokenAction::CairnWrite),
            can_manage_projects: role_permits(self.role, ApiTokenAction::ProjectManage),
            can_control_panes: role_permits(self.role, ApiTokenAction::PaneControl),
            is_admin: self.is_admin(),
        }
    }
}

fn allowed_repo_matches(repo: &str, pattern: &str) -> bool {
    let pat = pattern.trim();
    if pat.is_empty() {
        return false;
    }
    pat == "*" || pat.eq_ignore_ascii_case(repo) || repo_matches_scope(repo, pat)
}

/// Active exclusive floor-control lease on one terminal pane.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PaneLease {
    pub holder: String,
    pub machine_of_holder: String,
    pub fence: u64,
    pub acquired_ms: u64,
    pub expires_ms: u64,
}

/// Conflict returned when a caller attempts to acquire, control, or release a
/// pane currently leased by another active principal (or when tracked capacity
/// is exhausted).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PaneControlConflict {
    pub machine: String,
    pub pane_id: String,
    pub holder: String,
    pub holder_machine: String,
    pub fence: u64,
    pub expires_ms: u64,
    #[serde(default)]
    pub capacity_exhausted: bool,
}

impl PaneControlConflict {
    /// Human-readable conflict description for HTTP 409 responses and logs.
    #[must_use]
    pub fn message(&self) -> String {
        format!("{self}")
    }
}

impl fmt::Display for PaneControlConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct PaneSlot {
    controller: Option<PaneLease>,
    last_fence: u64,
    observers: BTreeMap<String, u64>,
}

impl PaneSlot {
    fn prune_expired(&mut self, now_ms: u64) {
        if self
            .controller
            .as_ref()
            .is_some_and(|lease| lease.expires_ms <= now_ms)
        {
            self.controller = None;
        }
        self.observers.retain(|_, expires_ms| *expires_ms > now_ms);
    }

    fn is_empty(&self) -> bool {
        self.controller.is_none() && self.observers.is_empty()
    }

    fn to_dto(&self, machine: &str, pane_id: &str, now_ms: u64) -> PaneControlStateDto {
        let active_lease = self
            .controller
            .as_ref()
            .filter(|lease| lease.expires_ms > now_ms);
        let observers: Vec<String> = self
            .observers
            .iter()
            .filter(|(_, exp)| **exp > now_ms)
            .map(|(principal, _)| principal.clone())
            .collect();
        let observer_count = observers.len();
        PaneControlStateDto {
            machine: machine.to_string(),
            pane_id: pane_id.to_string(),
            controller: active_lease.map(|lease| lease.holder.clone()),
            controller_machine: active_lease.map(|lease| lease.machine_of_holder.clone()),
            fence: active_lease.map_or(self.last_fence, |lease| lease.fence),
            expires_ms: active_lease.map(|lease| lease.expires_ms),
            observers,
            observer_count,
        }
    }
}

/// Pure bounded state machine governing terminal pane floor control, observers,
/// and multi-user presence heartbeats.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PaneLeaseRegistry {
    panes: BTreeMap<(String, String), PaneSlot>,
    presence: BTreeMap<String, PresenceEntryDto>,
    next_fence: u64,
}

impl PaneLeaseRegistry {
    /// Create an empty [`PaneLeaseRegistry`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the current count of tracked `(machine, pane_id)` slots.
    #[must_use]
    pub fn tracked_pane_count(&self) -> usize {
        self.panes.len()
    }

    fn allocate_fence(&mut self) -> u64 {
        self.next_fence = self.next_fence.saturating_add(1);
        self.next_fence
    }

    fn ensure_pane_capacity(
        &mut self,
        key: &(String, String),
        machine: &str,
        pane_id: &str,
        now_ms: u64,
    ) -> Result<(), PaneControlConflict> {
        if self.panes.contains_key(key) {
            return Ok(());
        }
        if self.panes.len() < MAX_TRACKED_PANES {
            return Ok(());
        }
        self.sweep_expired(now_ms);
        if self.panes.len() < MAX_TRACKED_PANES {
            return Ok(());
        }
        // Evict one observer-only (unleased) pane before refusing a controller lease.
        let unleased_key = self
            .panes
            .iter()
            .find(|(_, slot)| slot.controller.is_none())
            .map(|(pane_key, _)| pane_key.clone());
        if let Some(evict_key) = unleased_key {
            self.panes.remove(&evict_key);
            return Ok(());
        }
        Err(PaneControlConflict {
            machine: machine.to_string(),
            pane_id: pane_id.to_string(),
            holder: String::new(),
            holder_machine: String::new(),
            fence: 0,
            expires_ms: 0,
            capacity_exhausted: true,
        })
    }

    /// Acquire or renew exclusive floor control on `(machine, pane_id)`.
    ///
    /// - If unleased or expired, grants a fresh fenced lease.
    /// - If held by the same `principal`, renews `expires_ms` in place.
    /// - If held by another active principal and `force_admin` is `true`,
    ///   steals control with an incremented fence.
    /// - Otherwise returns [`PaneControlConflict`].
    ///
    /// # Errors
    /// Returns [`PaneControlConflict`] when another principal holds an active
    /// lease and `force_admin` is `false`, or when `MAX_TRACKED_PANES` active
    /// leases are already held.
    #[allow(clippy::too_many_arguments)]
    pub fn acquire(
        &mut self,
        machine: &str,
        pane_id: &str,
        principal: &str,
        holder_machine: &str,
        ttl_ms: Option<u64>,
        force_admin: bool,
        now_ms: u64,
    ) -> Result<PaneControlStateDto, PaneControlConflict> {
        let key = (machine.to_string(), pane_id.to_string());
        self.ensure_pane_capacity(&key, machine, pane_id, now_ms)?;

        let effective_ttl = effective_lease_ttl_ms(ttl_ms);
        let new_expires_ms = now_ms.saturating_add(effective_ttl);

        // Inspect existing active lease before allocating a new fence.
        enum Action {
            RenewSame,
            GrantNew,
            Conflict(PaneControlConflict),
        }

        let action = if let Some(slot) = self.panes.get_mut(&key) {
            slot.prune_expired(now_ms);
            match &slot.controller {
                None => Action::GrantNew,
                Some(active) if active.holder == principal => Action::RenewSame,
                Some(_) if force_admin => Action::GrantNew,
                Some(active) => Action::Conflict(PaneControlConflict {
                    machine: machine.to_string(),
                    pane_id: pane_id.to_string(),
                    holder: active.holder.clone(),
                    holder_machine: active.machine_of_holder.clone(),
                    fence: active.fence,
                    expires_ms: active.expires_ms,
                    capacity_exhausted: false,
                }),
            }
        } else {
            Action::GrantNew
        };

        match action {
            Action::Conflict(err) => Err(err),
            Action::RenewSame => {
                let slot = self.panes.entry(key).or_default();
                if let Some(active) = slot.controller.as_mut() {
                    active.machine_of_holder = holder_machine.to_string();
                    active.expires_ms = new_expires_ms;
                }
                Ok(slot.to_dto(machine, pane_id, now_ms))
            }
            Action::GrantNew => {
                let fence = self.allocate_fence();
                let slot = self.panes.entry(key).or_default();
                slot.last_fence = fence;
                slot.controller = Some(PaneLease {
                    holder: principal.to_string(),
                    machine_of_holder: holder_machine.to_string(),
                    fence,
                    acquired_ms: now_ms,
                    expires_ms: new_expires_ms,
                });
                Ok(slot.to_dto(machine, pane_id, now_ms))
            }
        }
    }

    /// Release floor control on `(machine, pane_id)`.
    ///
    /// Succeeds idempotently if unleased/expired, if held by `principal`, or if
    /// `force_admin` is `true`.
    ///
    /// # Errors
    /// Returns [`PaneControlConflict`] if another active principal holds the
    /// lease and `force_admin` is `false`.
    pub fn release(
        &mut self,
        machine: &str,
        pane_id: &str,
        principal: &str,
        force_admin: bool,
        now_ms: u64,
    ) -> Result<PaneControlStateDto, PaneControlConflict> {
        let key = (machine.to_string(), pane_id.to_string());
        let Some(slot) = self.panes.get_mut(&key) else {
            return Ok(empty_pane_state(machine, pane_id));
        };
        slot.prune_expired(now_ms);
        if let Some(active) = &slot.controller
            && active.holder != principal
            && !force_admin
        {
            return Err(PaneControlConflict {
                machine: machine.to_string(),
                pane_id: pane_id.to_string(),
                holder: active.holder.clone(),
                holder_machine: active.machine_of_holder.clone(),
                fence: active.fence,
                expires_ms: active.expires_ms,
                capacity_exhausted: false,
            });
        }
        slot.controller = None;
        let dto = slot.to_dto(machine, pane_id, now_ms);
        if slot.is_empty() {
            self.panes.remove(&key);
        }
        Ok(dto)
    }

    /// Check whether `principal` may send input to `(machine, pane_id)`.
    ///
    /// - If unleased/expired, auto-acquires control for [`DEFAULT_PANE_LEASE_MS`].
    /// - If already held by `principal`, renews control for [`DEFAULT_PANE_LEASE_MS`].
    /// - If held by another active principal, returns [`PaneControlConflict`].
    ///
    /// # Errors
    /// Returns [`PaneControlConflict`] when another active principal controls
    /// the pane or capacity is exhausted.
    pub fn check_control(
        &mut self,
        machine: &str,
        pane_id: &str,
        principal: &str,
        holder_machine: &str,
        now_ms: u64,
    ) -> Result<PaneControlStateDto, PaneControlConflict> {
        self.acquire(
            machine,
            pane_id,
            principal,
            holder_machine,
            Some(DEFAULT_PANE_LEASE_MS),
            false,
            now_ms,
        )
    }

    /// Record or refresh an observer heartbeat on `(machine, pane_id)` for
    /// [`OBSERVER_TTL_MS`].
    pub fn record_observer(
        &mut self,
        machine: &str,
        pane_id: &str,
        principal: &str,
        now_ms: u64,
    ) -> PaneControlStateDto {
        let key = (machine.to_string(), pane_id.to_string());
        if !self.panes.contains_key(&key) && self.panes.len() >= MAX_TRACKED_PANES {
            self.sweep_expired(now_ms);
            if self.panes.len() >= MAX_TRACKED_PANES {
                return empty_pane_state(machine, pane_id);
            }
        }
        let slot = self.panes.entry(key).or_default();
        slot.prune_expired(now_ms);
        let expires_ms = now_ms.saturating_add(OBSERVER_TTL_MS);
        if slot.observers.contains_key(principal) || slot.observers.len() < MAX_OBSERVERS_PER_PANE {
            slot.observers.insert(principal.to_string(), expires_ms);
        } else if let Some((oldest_key, oldest_exp)) = slot
            .observers
            .iter()
            .min_by_key(|(_, exp)| **exp)
            .map(|(k, exp)| (k.clone(), *exp))
            && oldest_exp < expires_ms
        {
            slot.observers.remove(&oldest_key);
            slot.observers.insert(principal.to_string(), expires_ms);
        }
        slot.to_dto(machine, pane_id, now_ms)
    }

    /// Record or refresh an explicit multi-user presence heartbeat (`POST /v1/presence`)
    /// with TTL [`OBSERVER_TTL_MS`]. When both `machine` and `pane_id` are
    /// provided, also registers the caller as an observer of that pane.
    pub fn record_presence(
        &mut self,
        principal: &str,
        machine_of_caller: &str,
        request: &PresenceHeartbeatRequest,
        now_ms: u64,
    ) -> PresenceEntryDto {
        if let (Some(target_machine), Some(pane_id)) =
            (request.machine.as_deref(), request.pane_id.as_deref())
        {
            let _ = self.record_observer(target_machine, pane_id, principal, now_ms);
        }

        let entry = PresenceEntryDto {
            principal: principal.to_string(),
            machine_of_caller: machine_of_caller.to_string(),
            view: request.view.clone(),
            target_machine: request.machine.clone(),
            pane_id: request.pane_id.clone(),
            repository: request.repository.clone(),
            change_id: request.change_id.clone(),
            expires_ms: now_ms.saturating_add(OBSERVER_TTL_MS),
        };

        if !self.presence.contains_key(principal) && self.presence.len() >= MAX_PRESENCE_ENTRIES {
            self.sweep_expired(now_ms);
            if self.presence.len() >= MAX_PRESENCE_ENTRIES
                && let Some(oldest_key) = self
                    .presence
                    .iter()
                    .min_by_key(|(_, item)| item.expires_ms)
                    .map(|(k, _)| k.clone())
            {
                self.presence.remove(&oldest_key);
            }
        }
        self.presence.insert(principal.to_string(), entry.clone());
        entry
    }

    /// Read the current floor-control and observer state for `(machine, pane_id)`
    /// at `now_ms` without mutating the registry.
    #[must_use]
    pub fn state(&self, machine: &str, pane_id: &str, now_ms: u64) -> PaneControlStateDto {
        let key = (machine.to_string(), pane_id.to_string());
        match self.panes.get(&key) {
            Some(slot) => slot.to_dto(machine, pane_id, now_ms),
            None => empty_pane_state(machine, pane_id),
        }
    }

    /// Prune all expired pane leases, observers, and presence heartbeats at `now_ms`.
    pub fn sweep_expired(&mut self, now_ms: u64) {
        for slot in self.panes.values_mut() {
            slot.prune_expired(now_ms);
        }
        self.panes.retain(|_, slot| !slot.is_empty());
        self.presence.retain(|_, entry| entry.expires_ms > now_ms);
    }

    /// Return a deterministically ordered snapshot of all active multi-user
    /// presence entries at `now_ms`, combining explicit presence heartbeats with
    /// active pane controllers and observers.
    #[must_use]
    pub fn all_presence(&self, now_ms: u64) -> Vec<PresenceEntryDto> {
        let mut entries = Vec::new();
        let mut covered_pane_principals: BTreeSet<(String, String, String)> = BTreeSet::new();

        for entry in self.presence.values() {
            if entry.expires_ms <= now_ms {
                continue;
            }
            if let (Some(target_machine), Some(pane_id)) =
                (entry.target_machine.as_ref(), entry.pane_id.as_ref())
            {
                covered_pane_principals.insert((
                    entry.principal.clone(),
                    target_machine.clone(),
                    pane_id.clone(),
                ));
            }
            entries.push(entry.clone());
        }

        for ((machine, pane_id), slot) in &self.panes {
            if let Some(lease) = slot.controller.as_ref().filter(|l| l.expires_ms > now_ms) {
                let key = (lease.holder.clone(), machine.clone(), pane_id.clone());
                if covered_pane_principals.insert(key) {
                    entries.push(PresenceEntryDto {
                        principal: lease.holder.clone(),
                        machine_of_caller: lease.machine_of_holder.clone(),
                        view: "pane_control".to_string(),
                        target_machine: Some(machine.clone()),
                        pane_id: Some(pane_id.clone()),
                        repository: None,
                        change_id: None,
                        expires_ms: lease.expires_ms,
                    });
                }
            }
            for (observer, &exp) in &slot.observers {
                if exp <= now_ms {
                    continue;
                }
                let key = (observer.clone(), machine.clone(), pane_id.clone());
                if covered_pane_principals.insert(key) {
                    entries.push(PresenceEntryDto {
                        principal: observer.clone(),
                        machine_of_caller: String::new(),
                        view: "pane_observe".to_string(),
                        target_machine: Some(machine.clone()),
                        pane_id: Some(pane_id.clone()),
                        repository: None,
                        change_id: None,
                        expires_ms: exp,
                    });
                }
            }
        }

        entries.sort_by(|a, b| {
            a.principal
                .cmp(&b.principal)
                .then_with(|| a.target_machine.cmp(&b.target_machine))
                .then_with(|| a.pane_id.cmp(&b.pane_id))
                .then_with(|| a.view.cmp(&b.view))
        });
        entries
    }
}

fn effective_lease_ttl_ms(ttl_ms: Option<u64>) -> u64 {
    match ttl_ms {
        None | Some(0) => DEFAULT_PANE_LEASE_MS,
        Some(ms) => ms.min(MAX_PANE_LEASE_MS),
    }
}

fn empty_pane_state(machine: &str, pane_id: &str) -> PaneControlStateDto {
    PaneControlStateDto {
        machine: machine.to_string(),
        pane_id: pane_id.to_string(),
        controller: None,
        controller_machine: None,
        fence: 0,
        expires_ms: None,
        observers: Vec::new(),
        observer_count: 0,
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    #[test]
    fn principal_identity_display_name_precedence_and_whoami() {
        let with_login = PrincipalIdentity {
            machine: "dev-laptop".to_string(),
            user_login: Some("alice@onix.dev".to_string()),
            token_id: Some("tok-123".to_string()),
            role: TokenRole::RepoWriter,
            allowed_repos: vec!["onixresearch/kiln".to_string()],
        };
        assert_eq!(with_login.display_name(), "alice@onix.dev");
        assert!(!with_login.is_admin());

        let whoami = with_login.to_whoami_dto();
        assert_eq!(whoami.principal, "alice@onix.dev");
        assert!(whoami.can_mutate_work);
        assert!(whoami.can_write_cairn);
        assert!(!whoami.can_manage_projects);
        assert!(whoami.can_control_panes);
        assert!(!whoami.is_admin);

        let with_token = PrincipalIdentity {
            machine: "ci-runner".to_string(),
            user_login: Some("   ".to_string()),
            token_id: Some("tok-abc".to_string()),
            role: TokenRole::PrAuthor,
            allowed_repos: Vec::new(),
        };
        assert_eq!(with_token.display_name(), "token:tok-abc");

        let machine_only = PrincipalIdentity {
            machine: "britton-desktop".to_string(),
            user_login: None,
            token_id: None,
            role: TokenRole::Admin,
            allowed_repos: Vec::new(),
        };
        assert_eq!(machine_only.display_name(), "britton-desktop");
        assert!(machine_only.is_admin());
    }

    #[test]
    fn principal_authorize_enforces_roles_and_repo_scopes() {
        let admin = PrincipalIdentity {
            machine: "britton-desktop".to_string(),
            user_login: Some("britton@onix.dev".to_string()),
            token_id: None,
            role: TokenRole::Admin,
            allowed_repos: vec!["only/one".to_string()],
        };
        assert!(
            admin
                .authorize(ApiTokenAction::ProjectManage, Some("other/repo"))
                .is_ok()
        );
        assert!(admin.authorize(ApiTokenAction::AdminControl, None).is_ok());

        let writer = PrincipalIdentity {
            machine: "alice-box".to_string(),
            user_login: Some("alice@onix.dev".to_string()),
            token_id: None,
            role: TokenRole::RepoWriter,
            allowed_repos: vec!["OnixResearch/kiln".to_string()],
        };
        assert!(
            writer
                .authorize(ApiTokenAction::WorkMutate, Some("onixresearch/KILN"))
                .is_ok()
        );
        assert!(
            writer
                .authorize(ApiTokenAction::PaneControl, Some("onixresearch/kiln"))
                .is_ok()
        );
        assert!(
            writer
                .authorize(ApiTokenAction::WorkMutate, Some("onixresearch/other"))
                .is_err()
        );
        assert!(
            writer
                .authorize(ApiTokenAction::ProjectManage, Some("onixresearch/kiln"))
                .is_err()
        );

        let wildcard_pr = PrincipalIdentity {
            machine: "bob-box".to_string(),
            user_login: Some("bob@onix.dev".to_string()),
            token_id: None,
            role: TokenRole::PrAuthor,
            allowed_repos: vec!["*".to_string()],
        };
        assert!(
            wildcard_pr
                .authorize(ApiTokenAction::CairnWrite, Some("any/repo"))
                .is_ok()
        );
        assert!(
            wildcard_pr
                .authorize(ApiTokenAction::ManageClaims, Some("any/repo"))
                .is_ok()
        );
        assert!(
            wildcard_pr
                .authorize(ApiTokenAction::PaneObserve, Some("any/repo"))
                .is_ok()
        );
        assert!(
            wildcard_pr
                .authorize(ApiTokenAction::PaneControl, Some("any/repo"))
                .is_err()
        );

        let reader = PrincipalIdentity {
            machine: "viewer-box".to_string(),
            user_login: Some("viewer@onix.dev".to_string()),
            token_id: None,
            role: TokenRole::ReadOnly,
            allowed_repos: Vec::new(),
        };
        assert!(
            reader
                .authorize(ApiTokenAction::PaneObserve, Some("onixresearch/kiln"))
                .is_ok()
        );
        assert!(
            reader
                .authorize(ApiTokenAction::CairnWrite, Some("onixresearch/kiln"))
                .is_err()
        );
    }

    #[test]
    fn pane_lease_acquire_renew_conflict_force_steal_release_and_expiry() {
        let mut reg = PaneLeaseRegistry::new();
        let now = 10_000;

        // Fresh acquire with capped TTL.
        let s1 = reg
            .acquire(
                "aspen3",
                "t2p",
                "alice@onix.dev",
                "alice-laptop",
                Some(MAX_PANE_LEASE_MS + 99_999),
                false,
                now,
            )
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(s1.controller.as_deref(), Some("alice@onix.dev"));
        assert_eq!(s1.controller_machine.as_deref(), Some("alice-laptop"));
        assert_eq!(s1.fence, 1);
        assert_eq!(s1.expires_ms, Some(now + MAX_PANE_LEASE_MS));

        // Bob is rejected without force_admin.
        let conflict = reg
            .acquire(
                "aspen3",
                "t2p",
                "bob@onix.dev",
                "bob-laptop",
                Some(60_000),
                false,
                now + 5_000,
            )
            .err()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(conflict.holder, "alice@onix.dev");
        assert_eq!(conflict.fence, 1);

        // Alice renews via check_control without incrementing fence.
        let s2 = reg
            .check_control(
                "aspen3",
                "t2p",
                "alice@onix.dev",
                "alice-laptop",
                now + 10_000,
            )
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(s2.fence, 1);
        assert_eq!(s2.expires_ms, Some(now + 10_000 + DEFAULT_PANE_LEASE_MS));

        // Non-holder non-admin release is rejected.
        assert!(
            reg.release("aspen3", "t2p", "bob@onix.dev", false, now + 11_000)
                .is_err()
        );

        // Admin force steal increments fence.
        let stolen = reg
            .acquire(
                "aspen3",
                "t2p",
                "admin@onix.dev",
                "britton-desktop",
                Some(120_000),
                true,
                now + 12_000,
            )
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(stolen.controller.as_deref(), Some("admin@onix.dev"));
        assert_eq!(stolen.fence, 2);
        assert_eq!(stolen.expires_ms, Some(now + 132_000));

        // After expiry, Bob can auto-acquire via check_control with incremented fence.
        let after_exp = reg
            .check_control("aspen3", "t2p", "bob@onix.dev", "bob-laptop", now + 132_000)
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(after_exp.controller.as_deref(), Some("bob@onix.dev"));
        assert_eq!(after_exp.fence, 3);

        // Holder release clears controller cleanly.
        let released = reg
            .release("aspen3", "t2p", "bob@onix.dev", false, now + 133_000)
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(released.controller, None);
        assert_eq!(released.expires_ms, None);
        assert_eq!(reg.tracked_pane_count(), 0);
    }

    #[test]
    fn observers_presence_and_sweep_respect_ttls_and_bounds() {
        let mut reg = PaneLeaseRegistry::new();
        let t0 = 1_000;

        let _ = reg.acquire(
            "aspen3",
            "w1:p1",
            "alice@onix.dev",
            "alice-box",
            Some(60_000),
            false,
            t0,
        );
        let st = reg.record_observer("aspen3", "w1:p1", "bob@onix.dev", t0 + 1_000);
        assert_eq!(st.observer_count, 1);
        assert_eq!(st.observers, vec!["bob@onix.dev".to_string()]);

        let _ = reg.record_presence(
            "carol@onix.dev",
            "carol-box",
            &PresenceHeartbeatRequest {
                view: "cairn".to_string(),
                machine: None,
                pane_id: None,
                repository: Some("onixresearch/kiln".to_string()),
                change_id: Some("multi-user".to_string()),
            },
            t0 + 2_000,
        );

        let all = reg.all_presence(t0 + 5_000);
        assert_eq!(all.len(), 3);
        let principals: Vec<&str> = all.iter().map(|e| e.principal.as_str()).collect();
        assert_eq!(
            principals,
            vec!["alice@onix.dev", "bob@onix.dev", "carol@onix.dev"]
        );

        // After OBSERVER_TTL_MS, observers and presence expire while controller remains active.
        let t_mid = t0 + 2_000 + OBSERVER_TTL_MS;
        let state_mid = reg.state("aspen3", "w1:p1", t_mid);
        assert_eq!(state_mid.controller.as_deref(), Some("alice@onix.dev"));
        assert_eq!(state_mid.observer_count, 0);

        reg.sweep_expired(t_mid);
        let all_mid = reg.all_presence(t_mid);
        assert_eq!(all_mid.len(), 1);
        assert_eq!(
            all_mid.first().map(|e| e.principal.as_str()),
            Some("alice@onix.dev")
        );

        // Observer cap per pane is enforced.
        for idx in 0..(MAX_OBSERVERS_PER_PANE + 10) {
            let _ = reg.record_observer("aspen3", "w1:p1", &format!("viewer-{idx:03}"), t_mid);
        }
        let capped = reg.state("aspen3", "w1:p1", t_mid);
        assert_eq!(capped.observer_count, MAX_OBSERVERS_PER_PANE);

        // Full sweep after lease expiry empties registry.
        reg.sweep_expired(t0 + 60_000 + OBSERVER_TTL_MS);
        assert_eq!(reg.tracked_pane_count(), 0);
        assert!(reg.all_presence(t0 + 60_000 + OBSERVER_TTL_MS).is_empty());
    }
}
