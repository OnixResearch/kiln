//! Host-owner profile types, plan enums, and domain-tagged hashing helpers.

use alloc::string::ToString;

/// Byte bound of one `owner/name` repository key.
pub const MAX_HOST_OWNER_REPOSITORY_BYTES: usize = 256;
/// Byte bound of one work-class project name.
pub const MAX_HOST_OWNER_PROJECT_BYTES: usize = 128;

pub(super) fn err(code: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, "admission", message)
}

pub(super) fn profile_error(message: &str) -> crate::types::Diagnostic {
    err("host_owner_profile", message)
}

/// Domain-tagged, length-prefixed BLAKE3 identity.
pub(super) fn tagged(
    domain: &str,
    parts: &[&str],
    numbers: &[u64],
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain.as_bytes());
    for part in parts {
        hasher.update(&(part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    for number in numbers {
        hasher.update(&number.to_le_bytes());
    }
    crate::types::ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string())
}

/// Typed host-local owner registration exported from
/// `config/fair-admission-host-owner.ncl`. Exporting it grants nothing; the
/// operator applies it through the implementer's `host-owner-*` commands.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostOwnerProfile {
    pub version: u16,
    pub owner: HostOwnerRegistration,
    pub campaign: crate::types::Alias,
    pub tenant: crate::types::Alias,
    /// Absolute deadline of the campaign root account and every queued work.
    pub deadline_ms: u64,
    /// Finite root allocation. Replay re-admits it and never resets it.
    pub quota: kiln_ci_core::fair_admission::Amounts,
    /// Exact amounts one admitted work reserves from this owner.
    pub per_work: kiln_ci_core::fair_admission::Amounts,
    pub limits: HostOwnerLimits,
    pub repositories: alloc::vec::Vec<HostOwnerRepository>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostOwnerRegistration {
    pub provider: crate::types::ProviderProfileId,
    /// Operator label of the host; not a cryptographic host identity.
    pub host: crate::types::Alias,
    /// Registration generation. Bump it whenever the declared capacity changes;
    /// observations and grants of another generation are stale.
    pub generation: u64,
    /// Declared host-local capacity, never a remote or provider observation.
    pub capacity: kiln_ci_core::fair_admission::Amounts,
    /// Validity window of one eligibility observation.
    pub observation_ttl_ms: u64,
    /// Upper bound of one reservation's lifetime.
    pub reservation_ttl_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostOwnerLimits {
    pub max_items: u32,
    pub max_bytes: u64,
    pub max_wait_ms: u64,
    pub max_observation_age_ms: u64,
    pub max_retry_after_ms: u64,
    pub max_children: u32,
    pub max_active: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostOwnerRepository {
    /// Kiln's lowercase durable repository key, `owner/name`.
    pub repository: alloc::string::String,
    pub classes: alloc::vec::Vec<HostOwnerWorkClass>,
}

/// A work class is the exact project and frozen verification profile an
/// admitted work carries; any other work in the repository is unregistered.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostOwnerWorkClass {
    pub name: crate::types::Alias,
    pub project: alloc::string::String,
    pub verification_profile: crate::types::ContentId,
}

/// What the shell must do to hold one claim's reservation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostReservationPlan {
    /// This exact operation is already retained; replay makes no new request.
    Retained(kiln_ci_core::fair_admission::OwnerReservation),
    /// Persist this tentative request, then ask the owner.
    Request(kiln_ci_core::fair_admission::OwnerReservation),
}

/// The host owner's answer to one persisted request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostOwnerDecision {
    Committed(kiln_ci_core::fair_admission::OwnerReply),
    /// The registered capacity is held by other retained reservations.
    OverCapacity,
    Expired,
    /// The request is not one this registration can grant.
    Mismatch,
}

/// The settlement an observed release permits.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostReleasePlan {
    /// The release was already settled with this exact receipt.
    Settled(kiln_ci_core::fair_admission::OwnerReservation),
    Settle {
        operation: crate::types::ContentId,
        provider: crate::types::ProviderProfileId,
        generation: u64,
        receipt: crate::types::ContentId,
        consumed: kiln_ci_core::fair_admission::Amounts,
    },
}
