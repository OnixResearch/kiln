//! Named exclusive locks and bounded counting permits with atomic all-or-nothing
//! multi-resource acquisition inside [`super::FleetClaimRegistry`].
//!
//! Composes directly with Kiln's monotonic fence space (`next_fence`) so impure
//! workflow effects reuse Kiln's single claim authority instead of introducing
//! a separate deploy mutex.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroU32;

use kiln_ci_core::nix_ci::{EffectLockMode, FencedResourceLeaseProof};

/// Schema tag for deterministic BLAKE3 resource lease identities.
pub const FLEET_RESOURCE_LEASE_SCHEMA: &str = "kiln.fleet-resource-lease.v1";
/// Maximum UTF-8 byte length for a named resource lock key.
pub const MAX_RESOURCE_NAME_BYTES: usize = 128;
/// Maximum distinct resources acquired atomically in a single [`ResourceLease`].
pub const MAX_RESOURCES_PER_LEASE: usize = 32;
/// Maximum simultaneous open resource leases in one [`super::FleetClaimRegistry`].
pub const MAX_OPEN_RESOURCE_LEASES: usize = 512;
/// Upper bound on permits for a [`ResourceLockMode::Counting`] pool.
pub const MAX_COUNTING_PERMIT_LIMIT: u32 = 1_024;

/// Concurrency discipline for one named fleet resource lock.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ResourceLockMode {
    /// At most one live lease may hold this resource at any time.
    Exclusive,
    /// Up to `limit` live leases may hold permits on this resource concurrently.
    Counting { limit: NonZeroU32 },
}

impl ResourceLockMode {
    /// Convert to [`EffectLockMode`] for `kiln-ci-core` authorization proofs.
    #[must_use]
    pub const fn to_effect_mode(self) -> EffectLockMode {
        match self {
            Self::Exclusive => EffectLockMode::Exclusive,
            Self::Counting { limit } => EffectLockMode::Counting { limit },
        }
    }
}

/// One named resource and lock discipline requested as part of an atomic acquisition.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceLockRequest {
    pub resource: String,
    pub mode: ResourceLockMode,
}

/// Atomic multi-resource acquisition request submitted to [`acquire_resource_leases`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceLeaseRequest {
    pub resources: Vec<ResourceLockRequest>,
    pub holder: super::FleetAgent,
    pub purpose: String,
    pub lease_ms: u64,
    #[serde(default = "crate::support::none")]
    pub attempt: Option<crate::types::ContentId>,
}

/// Lifecycle state of a fenced [`ResourceLease`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceLeaseState {
    Open,
    Released { at_ms: u64, note: String },
    Expired { at_ms: u64 },
}

/// One fenced multi-resource lease granted by Kiln's claim registry.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceLease {
    pub identity: crate::types::ContentId,
    pub holder: super::FleetAgent,
    pub purpose: String,
    pub resources: Vec<ResourceLockRequest>,
    pub fence: u64,
    pub granted_ms: u64,
    pub expires_ms: u64,
    pub state: ResourceLeaseState,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub attempt: Option<crate::types::ContentId>,
}

impl ResourceLease {
    /// Returns `true` iff this lease is open and has not expired at `now_ms`.
    #[must_use]
    pub fn is_live(&self, now_ms: u64) -> bool {
        self.state == ResourceLeaseState::Open && self.expires_ms > now_ms
    }

    /// Look up the lock mode held for `resource` by this lease, if any.
    #[must_use]
    pub fn mode_for(&self, resource: &str) -> Option<ResourceLockMode> {
        self.resources
            .iter()
            .find(|entry| entry.resource == resource)
            .map(|entry| entry.mode)
    }

    /// Returns `true` iff this lease holds `resource`.
    #[must_use]
    pub fn holds_resource(&self, resource: &str) -> bool {
        self.mode_for(resource).is_some()
    }
}

/// Typed refusal or conflict returned by resource lease operations.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResourceLockError {
    ExclusiveConflict {
        resource: String,
        held_by: String,
        holder_fence: u64,
        lease_identity: crate::types::ContentId,
    },
    CountingExhausted {
        resource: String,
        limit: u32,
        active_permits: u32,
    },
    ModeMismatch {
        resource: String,
        existing_mode: ResourceLockMode,
        requested_mode: ResourceLockMode,
    },
    DuplicateResource {
        resource: String,
    },
    UnknownLease {
        identity: crate::types::ContentId,
    },
    NotOpen {
        identity: crate::types::ContentId,
    },
    StaleFence {
        identity: crate::types::ContentId,
        expected_fence: u64,
        provided_fence: u64,
    },
    LeaseExpired {
        identity: crate::types::ContentId,
        expires_ms: u64,
        now_ms: u64,
    },
    InvalidRequest(crate::types::Diagnostic),
}

fn valid_resource_name(resource: &str) -> bool {
    !resource.is_empty()
        && resource.len() <= MAX_RESOURCE_NAME_BYTES
        && !resource.starts_with('/')
        && !resource.contains('\\')
        && resource.bytes().all(|byte| byte.is_ascii_graphic())
        && resource
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}

fn validate_lease_duration(lease_ms: u64) -> Result<(), ResourceLockError> {
    if !(super::MIN_CLAIM_LEASE_MS..=super::MAX_CLAIM_LEASE_MS).contains(&lease_ms) {
        return Err(ResourceLockError::InvalidRequest(crate::support::refusal(
            "fleet_resource_lease_duration",
            "lease_ms",
            "resource lease duration is outside MIN_CLAIM_LEASE_MS..=MAX_CLAIM_LEASE_MS",
        )));
    }
    Ok(())
}

fn validate_request(request: &ResourceLeaseRequest) -> Result<(), ResourceLockError> {
    if request.resources.is_empty() || request.resources.len() > MAX_RESOURCES_PER_LEASE {
        return Err(ResourceLockError::InvalidRequest(crate::support::refusal(
            "fleet_resource_count",
            "resources",
            "resource lease must request between 1 and MAX_RESOURCES_PER_LEASE resources",
        )));
    }
    request
        .holder
        .validate()
        .map_err(ResourceLockError::InvalidRequest)?;
    if !crate::support::bounded_line(&request.purpose, super::MAX_PURPOSE_BYTES) {
        return Err(ResourceLockError::InvalidRequest(crate::support::refusal(
            "fleet_resource_purpose",
            "purpose",
            "purpose is empty, oversized, or contains control characters",
        )));
    }
    validate_lease_duration(request.lease_ms)?;
    if let Some(attempt) = &request.attempt {
        attempt
            .validate()
            .map_err(ResourceLockError::InvalidRequest)?;
    }

    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for entry in &request.resources {
        if !valid_resource_name(&entry.resource) {
            return Err(ResourceLockError::InvalidRequest(crate::support::refusal(
                "fleet_resource_name",
                "resources.resource",
                "resource name must be bounded ASCII graphic path segments without `.` or `..`",
            )));
        }
        if let ResourceLockMode::Counting { limit } = entry.mode
            && limit.get() > MAX_COUNTING_PERMIT_LIMIT
        {
            return Err(ResourceLockError::InvalidRequest(crate::support::refusal(
                "fleet_resource_counting_limit",
                "resources.mode.limit",
                "counting permit limit exceeds MAX_COUNTING_PERMIT_LIMIT",
            )));
        }
        if !seen.insert(entry.resource.as_str()) {
            return Err(ResourceLockError::DuplicateResource {
                resource: entry.resource.clone(),
            });
        }
    }
    Ok(())
}

/// Deterministic BLAKE3 identity over sorted requested resources, holder, grant time, and fence.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] if framing bounds are exceeded.
pub fn resource_lease_identity(
    resources: &[ResourceLockRequest],
    holder: &super::FleetAgent,
    granted_ms: u64,
    fence: u64,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = Vec::new();
    crate::support::push_field(
        &mut bytes,
        FLEET_RESOURCE_LEASE_SCHEMA,
        "resource_lease.identity",
    )?;
    for entry in resources {
        crate::support::push_field(&mut bytes, &entry.resource, "resource_lease.identity")?;
        match entry.mode {
            ResourceLockMode::Exclusive => {
                crate::support::push_field(&mut bytes, "exclusive", "resource_lease.identity")?;
            }
            ResourceLockMode::Counting { limit } => {
                crate::support::push_field(&mut bytes, "counting", "resource_lease.identity")?;
                bytes.extend_from_slice(&limit.get().to_be_bytes());
            }
        }
    }
    crate::support::push_field(&mut bytes, &holder.tool, "resource_lease.identity")?;
    crate::support::push_field(&mut bytes, &holder.host, "resource_lease.identity")?;
    crate::support::push_field(&mut bytes, &holder.session, "resource_lease.identity")?;
    bytes.extend_from_slice(&granted_ms.to_be_bytes());
    bytes.extend_from_slice(&fence.to_be_bytes());
    crate::support::content_identity(&bytes)
}

/// Atomically acquire all requested named/counting resource locks in one
/// all-or-nothing transaction against `registry`.
///
/// If ANY requested exclusive lock is held, ANY counting pool is exhausted, or
/// ANY resource has a conflicting mode, zero resources are acquired, `registry`
/// is untouched (no partial leases, no fence bump), and a typed
/// [`ResourceLockError`] is returned.
///
/// # Errors
/// Returns [`ResourceLockError`] on validation failure, exclusive conflict,
/// counting permit exhaustion, mode mismatch, or registry capacity limits.
pub fn acquire_resource_leases(
    registry: &super::FleetClaimRegistry,
    mut request: ResourceLeaseRequest,
    now_ms: u64,
) -> Result<(super::FleetClaimRegistry, ResourceLease), ResourceLockError> {
    validate_request(&request)?;

    if registry.live_resource_leases(now_ms).count() >= MAX_OPEN_RESOURCE_LEASES {
        return Err(ResourceLockError::InvalidRequest(crate::support::refusal(
            "fleet_resource_lease_limit",
            "resource_leases",
            "open resource leases reached MAX_OPEN_RESOURCE_LEASES",
        )));
    }

    // Canonicalize resource order for deterministic validation and identity hashing.
    request
        .resources
        .sort_by(|left, right| left.resource.cmp(&right.resource));

    // All-or-nothing pre-flight across every requested resource BEFORE any state mutation.
    for req in &request.resources {
        let mut active_permits: u32 = 0;
        for live in registry.live_resource_leases(now_ms) {
            let Some(existing_mode) = live.mode_for(&req.resource) else {
                continue;
            };
            if existing_mode != req.mode {
                return Err(ResourceLockError::ModeMismatch {
                    resource: req.resource.clone(),
                    existing_mode,
                    requested_mode: req.mode,
                });
            }
            match req.mode {
                ResourceLockMode::Exclusive => {
                    return Err(ResourceLockError::ExclusiveConflict {
                        resource: req.resource.clone(),
                        held_by: live.holder.label(),
                        holder_fence: live.fence,
                        lease_identity: live.identity.clone(),
                    });
                }
                ResourceLockMode::Counting { .. } => {
                    active_permits = active_permits.saturating_add(1);
                }
            }
        }
        if let ResourceLockMode::Counting { limit } = req.mode
            && active_permits >= limit.get()
        {
            return Err(ResourceLockError::CountingExhausted {
                resource: req.resource.clone(),
                limit: limit.get(),
                active_permits,
            });
        }
    }

    let fence = registry.next_fence;
    let next_fence = fence.checked_add(1).ok_or_else(|| {
        ResourceLockError::InvalidRequest(crate::support::refusal(
            "fleet_claim_fence",
            "next_fence",
            "fleet claim fences are exhausted",
        ))
    })?;
    let expires_ms = now_ms.checked_add(request.lease_ms).ok_or_else(|| {
        ResourceLockError::InvalidRequest(crate::support::refusal(
            "fleet_resource_lease_duration",
            "lease_ms",
            "resource lease overflows the clock",
        ))
    })?;
    let identity = resource_lease_identity(&request.resources, &request.holder, now_ms, fence)
        .map_err(ResourceLockError::InvalidRequest)?;
    if registry.resource_leases.contains_key(&identity) {
        return Err(ResourceLockError::InvalidRequest(crate::support::refusal(
            "fleet_resource_lease_identity",
            "resource_lease.identity",
            "resource lease identity already exists",
        )));
    }

    let lease = ResourceLease {
        identity: identity.clone(),
        holder: request.holder,
        purpose: request.purpose,
        resources: request.resources,
        fence,
        granted_ms: now_ms,
        expires_ms,
        state: ResourceLeaseState::Open,
        attempt: request.attempt,
    };

    let mut next = registry.clone();
    next.next_fence = next_fence;
    next.resource_leases.insert(identity, lease.clone());
    Ok((next, lease))
}

fn current_open_lease<'a>(
    registry: &'a super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    fence: u64,
) -> Result<&'a ResourceLease, ResourceLockError> {
    let lease = registry
        .resource_leases
        .get(identity)
        .ok_or_else(|| ResourceLockError::UnknownLease {
            identity: identity.clone(),
        })?;
    if lease.state != ResourceLeaseState::Open {
        return Err(ResourceLockError::NotOpen {
            identity: identity.clone(),
        });
    }
    if lease.fence != fence {
        return Err(ResourceLockError::StaleFence {
            identity: identity.clone(),
            expected_fence: lease.fence,
            provided_fence: fence,
        });
    }
    Ok(lease)
}

/// Renew an active, fenced [`ResourceLease`].
///
/// # Errors
/// Returns [`ResourceLockError`] if the lease is unknown, closed, expired,
/// fence-mismatched, or the requested duration is out of bounds.
pub fn renew_resource_lease(
    registry: &super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    fence: u64,
    lease_ms: u64,
    now_ms: u64,
) -> Result<(super::FleetClaimRegistry, ResourceLease), ResourceLockError> {
    validate_lease_duration(lease_ms)?;
    let lease = current_open_lease(registry, identity, fence)?;
    if lease.expires_ms <= now_ms {
        return Err(ResourceLockError::LeaseExpired {
            identity: identity.clone(),
            expires_ms: lease.expires_ms,
            now_ms,
        });
    }
    let expires_ms = now_ms.checked_add(lease_ms).ok_or_else(|| {
        ResourceLockError::InvalidRequest(crate::support::refusal(
            "fleet_resource_lease_duration",
            "lease_ms",
            "resource lease overflows the clock",
        ))
    })?;
    let mut updated = lease.clone();
    updated.expires_ms = expires_ms;
    let mut next = registry.clone();
    next.resource_leases
        .insert(identity.clone(), updated.clone());
    Ok((next, updated))
}

/// Release an open, fenced [`ResourceLease`], immediately freeing all its
/// exclusive locks and counting permits atomically.
///
/// # Errors
/// Returns [`ResourceLockError`] if the note is invalid or the lease is unknown,
/// closed, or fence-mismatched.
pub fn release_resource_lease(
    registry: &super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    fence: u64,
    note: String,
    now_ms: u64,
) -> Result<(super::FleetClaimRegistry, ResourceLease), ResourceLockError> {
    if !note.is_empty() && !crate::support::bounded_line(&note, super::MAX_RELEASE_NOTE_BYTES) {
        return Err(ResourceLockError::InvalidRequest(crate::support::refusal(
            "fleet_resource_lease_note",
            "note",
            "release note is oversized or contains control characters",
        )));
    }
    let lease = current_open_lease(registry, identity, fence)?;
    let mut released = lease.clone();
    released.state = ResourceLeaseState::Released { at_ms: now_ms, note };
    let mut next = registry.clone();
    next.resource_leases
        .insert(identity.clone(), released.clone());
    Ok((next, released))
}

/// Sweep all expired open [`ResourceLease`] entries at `now_ms`.
#[must_use]
pub fn sweep_resource_leases(
    registry: &super::FleetClaimRegistry,
    now_ms: u64,
) -> (super::FleetClaimRegistry, Vec<crate::types::ContentId>) {
    let mut next = registry.clone();
    let mut swept = Vec::new();
    for lease in next.resource_leases.values_mut() {
        if lease.state == ResourceLeaseState::Open && lease.expires_ms <= now_ms {
            lease.state = ResourceLeaseState::Expired { at_ms: now_ms };
            swept.push(lease.identity.clone());
        }
    }
    (next, swept)
}

/// Build [`FencedResourceLeaseProof`] records from `registry` for a lease at
/// `now_ms`, using the highest observed fence for each resource as
/// `current_authority_fence` (so superseded leases immediately present a stale
/// fence to `kiln_ci_core::nix_ci::authorize_effect`).
///
/// # Errors
/// Returns [`ResourceLockError::UnknownLease`] if `identity` is not in `registry`.
pub fn lease_proofs_for(
    registry: &super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    now_ms: u64,
) -> Result<Vec<FencedResourceLeaseProof>, ResourceLockError> {
    let lease = registry
        .resource_leases
        .get(identity)
        .ok_or_else(|| ResourceLockError::UnknownLease {
            identity: identity.clone(),
        })?;
    let active = lease.is_live(now_ms);
    let mut proofs = Vec::with_capacity(lease.resources.len());
    for entry in &lease.resources {
        let current_authority_fence = match entry.mode {
            ResourceLockMode::Exclusive => registry
                .highest_fence_for_resource(&entry.resource)
                .unwrap_or(lease.fence),
            ResourceLockMode::Counting { .. } => {
                if active {
                    lease.fence
                } else {
                    registry
                        .highest_fence_for_resource(&entry.resource)
                        .unwrap_or(lease.fence)
                }
            }
        };
        proofs.push(FencedResourceLeaseProof {
            lease_identity: lease.identity.clone(),
            resource: entry.resource.clone(),
            mode: entry.mode.to_effect_mode(),
            lease_fence: lease.fence,
            current_authority_fence,
            expires_at_ms: lease.expires_ms,
            active,
        });
    }
    Ok(proofs)
}

impl super::FleetClaimRegistry {
    /// Live resource leases at `now_ms`, in identity order.
    pub fn live_resource_leases(&self, now_ms: u64) -> impl Iterator<Item = &ResourceLease> {
        self.resource_leases
            .values()
            .filter(move |lease| lease.is_live(now_ms))
    }

    /// Number of currently active permits held on `resource` at `now_ms`.
    #[must_use]
    pub fn active_resource_permits(&self, resource: &str, now_ms: u64) -> u32 {
        self.live_resource_leases(now_ms)
            .filter(|lease| lease.holds_resource(resource))
            .fold(0u32, |acc, _| acc.saturating_add(1))
    }

    /// Highest monotonic fence ever granted for `resource` in this registry.
    #[must_use]
    pub fn highest_fence_for_resource(&self, resource: &str) -> Option<u64> {
        self.resource_leases
            .values()
            .filter(|lease| lease.holds_resource(resource))
            .map(|lease| lease.fence)
            .max()
    }
}
