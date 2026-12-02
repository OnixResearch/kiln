//! Synthetic read-only JSON projection payloads for the disposable console.

pub(crate) mod admission;
pub(crate) mod fleet;
pub(crate) mod inbox;
pub(crate) mod index;
pub(crate) mod repos;

pub(crate) const SYNTHETIC_PROJECT_REPOSITORY_LABEL: &str = "example/release-service";
pub(crate) const EVENT_HUB_SCHEMA: &str = "kiln.events.v1";
pub(crate) const ATTENTION_SCHEMA: &str = "kiln.implementation-attention.v1";
pub(crate) const ADMISSION_SCHEMA: &str = "kiln.implementation-admission.v1";
pub(crate) const CAMPAIGN_INDEX_SCHEMA: &str = "kiln.implementation-campaigns.v1";
pub(crate) const REPOSITORIES_SCHEMA: &str = "kiln.repositories.v1";
pub(crate) const GUEST_MOVE_OVERVIEW_SCHEMA: &str = "kiln.fleet-guest-move-overview.v1";

pub(crate) const CLAIM_LEASE_MS: u64 = 4 * 60 * 60 * 1_000;
pub(crate) const EXPIRING_CLAIM_REMAINING_MS: u64 = 10 * 60 * 1_000;
pub(crate) const HEALTHY_CLAIM_REMAINING_MS: u64 = 120 * 60 * 1_000;
pub(crate) const EXPIRED_CLAIM_AGE_MS: u64 = 25 * 60 * 1_000;
pub(crate) const STALE_OBSERVATION_MS: u64 = 12 * 60 * 1_000;
pub(crate) const FOREIGN_STALE_AFTER_MS: u64 = 6 * 60 * 60 * 1_000;
pub(crate) const SERVING_VALIDITY_WINDOW_MS: u64 = 5 * 60 * 1_000;
