//! Durable, bounded, coalescing forge status outbox types and state machine.

use alloc::borrow::ToOwned;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use super::*;
use crate::parity_cutover::ShadowIsolationPolicy;

// ---------------------------------------------------------------------------
// Durable status outbox
// ---------------------------------------------------------------------------

/// One forge status slot. At most one live entry exists per key.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct StatusOutboxKey {
    pub forge: ForgeKind,
    pub repository: RepositoryKey,
    pub revision_sha: RevisionSha,
    pub context: StatusContext,
}

impl StatusOutboxKey {
    /// Deterministic stable external idempotency key for this slot.
    #[must_use]
    pub fn identity(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        for field in [
            "kiln.forge-projection.outbox-key.v1",
            self.forge.as_str(),
            self.repository.as_str(),
            self.revision_sha.as_str(),
            self.context.as_str(),
        ] {
            let length = u64::try_from(field.len()).unwrap_or(u64::MAX);
            hasher.update(&length.to_be_bytes());
            hasher.update(field.as_bytes());
        }
        String::from(hasher.finalize().to_hex().as_str())
    }
}

/// Monotonic status version: candidate generation within its lane, then the
/// canonical status sequence within that candidate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct StatusVersion {
    pub generation: u64,
    pub sequence: u64,
}

/// A desired forge status for one key.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StatusUpdate {
    pub key: StatusOutboxKey,
    pub lane: Lane,
    pub version: StatusVersion,
    pub state: CommitState,
    pub description: String,
    /// Stable external idempotency key (for example the Kiln run identity).
    pub external_id: String,
}

impl StatusUpdate {
    /// Build a validated update for a bound candidate.
    ///
    /// # Errors
    /// Rejects invalid external ids or control-bearing/oversized descriptions.
    pub fn for_binding(
        binding: &CandidateBinding,
        context: StatusContext,
        sequence: u64,
        state: CommitState,
        description: &str,
        external_id: &str,
    ) -> Result<Self, ProjectionError> {
        admit_external_id(external_id)?;
        if description.chars().count() > MAX_DESCRIPTION_CHARS
            || description.chars().any(char::is_control)
        {
            return Err(ProjectionError::InvalidDescription);
        }
        Ok(Self {
            key: StatusOutboxKey {
                forge: binding.forge,
                repository: binding.repository.clone(),
                revision_sha: binding.revision.clone(),
                context,
            },
            lane: binding.lane,
            version: StatusVersion {
                generation: binding.generation,
                sequence,
            },
            state,
            description: description.to_owned(),
            external_id: external_id.to_owned(),
        })
    }

    /// Delivery channel selected by forge capability.
    #[must_use]
    pub fn channel(&self) -> DeliveryChannel {
        self.key.forge.channel_for(self.key.context.kind())
    }
}

/// Build the `kiln/ci` aggregate update for a bound candidate.
///
/// # Errors
/// See [`StatusUpdate::for_binding`].
pub fn aggregate_update(
    binding: &CandidateBinding,
    rows: &[AttributeRow],
    evaluation_complete: bool,
    sequence: u64,
    external_id: &str,
) -> Result<StatusUpdate, ProjectionError> {
    aggregate_update_in_mode(
        binding,
        rows,
        evaluation_complete,
        sequence,
        external_id,
        AggregateMode::Production,
    )
}

/// Which aggregate context a status plan targets.
///
/// `Production` is the authoritative `kiln/ci` context. `Shadow` is the
/// isolated `kiln/ci-shadow` context, selectable only under a policy that
/// passes [`ShadowIsolationPolicy::validate`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AggregateMode<'a> {
    Production,
    Shadow(&'a ShadowIsolationPolicy),
}

impl AggregateMode<'_> {
    /// Resolve the aggregate context, failing closed for an unisolated shadow.
    ///
    /// # Errors
    /// See [`StatusContext::shadow_aggregate`].
    pub fn context(self) -> Result<StatusContext, ProjectionError> {
        match self {
            Self::Production => Ok(StatusContext::aggregate()),
            Self::Shadow(policy) => StatusContext::shadow_aggregate(policy),
        }
    }
}

/// Build the aggregate update for a bound candidate in an explicit mode.
///
/// # Errors
/// Rejects an invalid or unisolated shadow policy, plus the errors of
/// [`StatusUpdate::for_binding`].
pub fn aggregate_update_in_mode(
    binding: &CandidateBinding,
    rows: &[AttributeRow],
    evaluation_complete: bool,
    sequence: u64,
    external_id: &str,
    mode: AggregateMode<'_>,
) -> Result<StatusUpdate, ProjectionError> {
    let context = mode.context()?;
    let decision = reduce_aggregate(rows, evaluation_complete);
    StatusUpdate::for_binding(
        binding,
        context,
        sequence,
        decision.state,
        &decision.description,
        external_id,
    )
}

/// Bounded exponential retry policy for 429 and 5xx responses.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RetryPolicy {
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub max_attempts: u32,
}

impl RetryPolicy {
    /// Reviewed defaults.
    #[must_use]
    pub const fn reviewed() -> Self {
        Self {
            base_delay_ms: DEFAULT_RETRY_BASE_DELAY_MS,
            max_delay_ms: DEFAULT_RETRY_MAX_DELAY_MS,
            max_attempts: DEFAULT_RETRY_MAX_ATTEMPTS,
        }
    }

    fn validate(self) -> Result<Self, ProjectionError> {
        if self.base_delay_ms == 0
            || self.max_delay_ms < self.base_delay_ms
            || self.max_delay_ms > MAX_RETRY_DELAY_MS
            || self.max_attempts == 0
            || self.max_attempts > MAX_RETRY_ATTEMPTS
        {
            return Err(ProjectionError::InvalidLimits);
        }
        Ok(self)
    }

    /// Delay before the next attempt after `attempts` failures, honouring a
    /// provider `Retry-After` hint but never exceeding the policy ceiling.
    #[must_use]
    pub fn delay_ms(self, attempts: u32, retry_after_ms: Option<u64>) -> u64 {
        let exponent = attempts.saturating_sub(1).min(u64::BITS - 1);
        let factor = 1_u64.checked_shl(exponent).unwrap_or(u64::MAX);
        let backoff = self.base_delay_ms.saturating_mul(factor);
        backoff
            .max(retry_after_ms.unwrap_or(0))
            .min(self.max_delay_ms)
    }
}

/// Outbox capacity and retry bounds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OutboxLimits {
    pub max_entries: usize,
    pub retry: RetryPolicy,
}

impl OutboxLimits {
    /// Reviewed defaults.
    #[must_use]
    pub const fn reviewed() -> Self {
        Self {
            max_entries: DEFAULT_MAX_OUTBOX_ENTRIES,
            retry: RetryPolicy::reviewed(),
        }
    }

    /// Validate configured bounds.
    ///
    /// # Errors
    /// Rejects zero or excessive capacity and invalid retry policies.
    pub fn validate(self) -> Result<Self, ProjectionError> {
        if self.max_entries == 0 || self.max_entries > MAX_OUTBOX_ENTRIES {
            return Err(ProjectionError::InvalidLimits);
        }
        self.retry.validate()?;
        Ok(self)
    }
}

/// Lifecycle of one outbox entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxPhase {
    Ready,
    Delivered,
    /// Retry budget exhausted or permanently rejected; read-only
    /// reconciliation or a newer version is required.
    Abandoned,
}

/// Durable outbox entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OutboxEntry {
    pub update: StatusUpdate,
    pub phase: OutboxPhase,
    pub attempts: u32,
    pub next_attempt_at_ms: u64,
}

/// Current head of one projection lane.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LaneRecord {
    pub forge: ForgeKind,
    pub repository: RepositoryKey,
    pub lane: Lane,
    pub revision_sha: RevisionSha,
    pub generation: u64,
}

/// Forge-wide rate-limit window.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RateLimitRecord {
    pub forge: ForgeKind,
    pub until_ms: u64,
}

/// JSON-safe durable snapshot of a [`StatusOutbox`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutboxSnapshot {
    pub schema: String,
    pub entries: Vec<OutboxEntry>,
    pub lanes: Vec<LaneRecord>,
    pub rate_limits: Vec<RateLimitRecord>,
}

/// Snapshot schema identity.
pub const OUTBOX_SNAPSHOT_SCHEMA: &str = "kiln.forge-status-outbox.v1";

/// Result of offering an update to the outbox.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub enum EnqueueOutcome {
    /// A new or re-opened entry is ready for delivery.
    Accepted,
    /// A not-yet-delivered older version was replaced; only the newest is sent.
    Coalesced { replaced: StatusVersion },
    /// The exact version is already recorded (webhook or poll replay).
    Duplicate,
    /// An older version than the recorded one; it never overwrites.
    Stale,
    /// The lane has moved to a newer generation (force push or train rebuild).
    Superseded,
    /// The bounded outbox has no evictable delivered entry.
    Full,
}

/// Result of advancing a lane head.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub enum LaneAdvance {
    /// The lane moved; `dropped` undelivered entries of older generations were removed.
    Advanced { dropped: usize },
    /// The lane already names this revision and generation.
    Current,
    /// An older or conflicting generation; nothing changed.
    Stale,
}

/// Provider response classification for one delivery attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryResult {
    Delivered,
    /// HTTP 429 or a forge secondary rate limit; applies forge-wide.
    RateLimited {
        retry_after_ms: Option<u64>,
    },
    /// HTTP 408 or 5xx; retry this entry with backoff.
    ServerError {
        status: u16,
    },
    /// Transport failure, timeout or ambiguous write outcome without a usable
    /// HTTP status; retry this entry with backoff (status writes are
    /// last-writer-wins per context, so a repeated write is safe).
    Transient,
    /// Any other 4xx; permanent for this version.
    Rejected {
        status: u16,
    },
    /// Refused before or after transport by local admission (binding,
    /// credential or plan mismatch); permanent for this version.
    Refused,
}

/// Classify an HTTP response status for an outbox delivery.
#[must_use]
pub fn classify_http_status(status: u16, retry_after_ms: Option<u64>) -> DeliveryResult {
    match status {
        200..=299 => DeliveryResult::Delivered,
        429 => DeliveryResult::RateLimited { retry_after_ms },
        403 if retry_after_ms.is_some() => DeliveryResult::RateLimited { retry_after_ms },
        408 | 500..=599 => DeliveryResult::ServerError { status },
        other => DeliveryResult::Rejected { status: other },
    }
}

/// Outcome of recording a delivery attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub enum DeliveryRecord {
    Delivered,
    Retrying {
        next_attempt_at_ms: u64,
    },
    Abandoned,
    /// The attempt carried an older version than the entry now holds; the
    /// newer version stays ready and the old result is ignored.
    Superseded,
    /// No entry exists for the key (evicted or lane-dropped).
    Unknown,
}

/// One entry selected for delivery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeliveryRequest {
    pub key: StatusOutboxKey,
    pub version: StatusVersion,
    pub state: CommitState,
    pub description: String,
    pub external_id: String,
    pub channel: DeliveryChannel,
}

type LaneIndex = (ForgeKind, RepositoryKey, Lane);

#[derive(Clone, Debug, Eq, PartialEq)]
struct LaneHead {
    revision_sha: RevisionSha,
    generation: u64,
}

/// Durable, bounded, coalescing forge status outbox.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatusOutbox {
    limits: OutboxLimits,
    entries: BTreeMap<StatusOutboxKey, OutboxEntry>,
    lanes: BTreeMap<LaneIndex, LaneHead>,
    rate_limited_until: BTreeMap<ForgeKind, u64>,
}

impl StatusOutbox {
    /// An empty outbox.
    ///
    /// # Errors
    /// Rejects invalid limits.
    pub fn new(limits: OutboxLimits) -> Result<Self, ProjectionError> {
        Ok(Self {
            limits: limits.validate()?,
            entries: BTreeMap::new(),
            lanes: BTreeMap::new(),
            rate_limited_until: BTreeMap::new(),
        })
    }

    /// An empty outbox pre-configured with statically valid [`OutboxLimits::reviewed`].
    #[must_use]
    pub const fn reviewed() -> Self {
        Self {
            limits: OutboxLimits::reviewed(),
            entries: BTreeMap::new(),
            lanes: BTreeMap::new(),
            rate_limited_until: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn limits(&self) -> OutboxLimits {
        self.limits
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub fn entry(&self, key: &StatusOutboxKey) -> Option<&OutboxEntry> {
        self.entries.get(key)
    }

    /// Entries in deterministic key order.
    pub fn entries(&self) -> impl Iterator<Item = &OutboxEntry> {
        self.entries.values()
    }

    /// Current head of a lane.
    #[must_use]
    pub fn lane_head(
        &self,
        forge: ForgeKind,
        repository: &RepositoryKey,
        lane: Lane,
    ) -> Option<(&RevisionSha, u64)> {
        self.lanes
            .get(&(forge, repository.clone(), lane))
            .map(|head| (&head.revision_sha, head.generation))
    }

    /// End of the forge-wide rate-limit window, if one is active at `now_ms`.
    #[must_use]
    pub fn rate_limited_until(&self, forge: ForgeKind, now_ms: u64) -> Option<u64> {
        self.rate_limited_until
            .get(&forge)
            .copied()
            .filter(|until| *until > now_ms)
    }

    /// Move a lane to a newer revision generation (for example after a
    /// force push). Undelivered entries of older generations in the lane are
    /// dropped so stale revisions are never published afterwards.
    pub fn advance_lane(
        &mut self,
        forge: ForgeKind,
        repository: &RepositoryKey,
        lane: Lane,
        revision_sha: &RevisionSha,
        generation: u64,
    ) -> LaneAdvance {
        let index = (forge, repository.clone(), lane);
        if let Some(head) = self.lanes.get(&index) {
            if generation < head.generation
                || (generation == head.generation && &head.revision_sha != revision_sha)
            {
                return LaneAdvance::Stale;
            }
            if generation == head.generation {
                return LaneAdvance::Current;
            }
        }
        self.lanes.insert(
            index,
            LaneHead {
                revision_sha: revision_sha.clone(),
                generation,
            },
        );
        let before = self.entries.len();
        self.entries.retain(|key, entry| {
            !(key.forge == forge
                && &key.repository == repository
                && entry.update.lane == lane
                && entry.update.version.generation < generation
                && entry.phase == OutboxPhase::Ready)
        });
        LaneAdvance::Advanced {
            dropped: before.saturating_sub(self.entries.len()),
        }
    }

    /// Offer an update. Never lets an older revision or version overwrite a
    /// newer one, and replaces an undelivered older version in place.
    pub fn enqueue(&mut self, update: StatusUpdate) -> EnqueueOutcome {
        match self.advance_lane(
            update.key.forge,
            &update.key.repository,
            update.lane,
            &update.key.revision_sha,
            update.version.generation,
        ) {
            LaneAdvance::Stale => return EnqueueOutcome::Superseded,
            LaneAdvance::Current | LaneAdvance::Advanced { .. } => {}
        }
        if let Some(entry) = self.entries.get_mut(&update.key) {
            if update.version == entry.update.version {
                return if update == entry.update {
                    EnqueueOutcome::Duplicate
                } else {
                    EnqueueOutcome::Stale
                };
            }
            if update.version < entry.update.version {
                return EnqueueOutcome::Stale;
            }
            let replaced = entry.update.version;
            let previous = entry.phase;
            entry.update = update;
            return match previous {
                // Keep attempts and backoff so coalescing never shortcuts a
                // provider rate limit.
                OutboxPhase::Ready => EnqueueOutcome::Coalesced { replaced },
                OutboxPhase::Delivered | OutboxPhase::Abandoned => {
                    entry.phase = OutboxPhase::Ready;
                    entry.attempts = 0;
                    EnqueueOutcome::Accepted
                }
            };
        }
        if self.entries.len() >= self.limits.max_entries && !self.evict_one_delivered() {
            return EnqueueOutcome::Full;
        }
        self.entries.insert(
            update.key.clone(),
            OutboxEntry {
                update,
                phase: OutboxPhase::Ready,
                attempts: 0,
                next_attempt_at_ms: 0,
            },
        );
        EnqueueOutcome::Accepted
    }

    fn evict_one_delivered(&mut self) -> bool {
        let victim = self
            .entries
            .iter()
            .find(|(_, entry)| entry.phase == OutboxPhase::Delivered)
            .map(|(key, _)| key.clone());
        match victim {
            Some(key) => self.entries.remove(&key).is_some(),
            None => false,
        }
    }

    /// Ready entries due at `now_ms`, skipping forges inside a rate-limit
    /// window, in deterministic key order, at most `max_batch`.
    #[must_use]
    pub fn due(&self, now_ms: u64, max_batch: usize) -> Vec<DeliveryRequest> {
        self.entries
            .values()
            .filter(|entry| {
                entry.phase == OutboxPhase::Ready
                    && entry.next_attempt_at_ms <= now_ms
                    && self
                        .rate_limited_until(entry.update.key.forge, now_ms)
                        .is_none()
            })
            .take(max_batch)
            .map(|entry| DeliveryRequest {
                key: entry.update.key.clone(),
                version: entry.update.version,
                state: entry.update.state,
                description: entry.update.description.clone(),
                external_id: entry.update.external_id.clone(),
                channel: entry.update.channel(),
            })
            .collect()
    }

    /// Record one delivery attempt for `version` of `key`.
    pub fn record_delivery(
        &mut self,
        key: &StatusOutboxKey,
        version: StatusVersion,
        result: DeliveryResult,
        now_ms: u64,
    ) -> DeliveryRecord {
        let retry = self.limits.retry;
        if let DeliveryResult::RateLimited { retry_after_ms } = result {
            let attempts = self
                .entries
                .get(key)
                .map_or(1, |entry| entry.attempts.saturating_add(1));
            let until = now_ms.saturating_add(retry.delay_ms(attempts, retry_after_ms));
            let window = self.rate_limited_until.entry(key.forge).or_insert(0);
            *window = (*window).max(until);
        }
        let Some(entry) = self.entries.get_mut(key) else {
            return DeliveryRecord::Unknown;
        };
        if entry.update.version != version || entry.phase != OutboxPhase::Ready {
            return DeliveryRecord::Superseded;
        }
        let retry_after = match result {
            DeliveryResult::Delivered => {
                entry.phase = OutboxPhase::Delivered;
                entry.attempts = 0;
                entry.next_attempt_at_ms = 0;
                return DeliveryRecord::Delivered;
            }
            DeliveryResult::Rejected { .. } | DeliveryResult::Refused => {
                entry.phase = OutboxPhase::Abandoned;
                return DeliveryRecord::Abandoned;
            }
            DeliveryResult::RateLimited { retry_after_ms } => retry_after_ms,
            DeliveryResult::ServerError { .. } | DeliveryResult::Transient => None,
        };
        entry.attempts = entry.attempts.saturating_add(1);
        if entry.attempts >= retry.max_attempts {
            entry.phase = OutboxPhase::Abandoned;
            return DeliveryRecord::Abandoned;
        }
        let next = now_ms.saturating_add(retry.delay_ms(entry.attempts, retry_after));
        entry.next_attempt_at_ms = next;
        DeliveryRecord::Retrying {
            next_attempt_at_ms: next,
        }
    }

    /// JSON-safe durable snapshot.
    #[must_use]
    pub fn snapshot(&self) -> OutboxSnapshot {
        OutboxSnapshot {
            schema: OUTBOX_SNAPSHOT_SCHEMA.to_owned(),
            entries: self.entries.values().cloned().collect(),
            lanes: self
                .lanes
                .iter()
                .map(|((forge, repository, lane), head)| LaneRecord {
                    forge: *forge,
                    repository: repository.clone(),
                    lane: *lane,
                    revision_sha: head.revision_sha.clone(),
                    generation: head.generation,
                })
                .collect(),
            rate_limits: self
                .rate_limited_until
                .iter()
                .map(|(forge, until_ms)| RateLimitRecord {
                    forge: *forge,
                    until_ms: *until_ms,
                })
                .collect(),
        }
    }

    /// Restore a durable snapshot under `limits`.
    ///
    /// # Errors
    /// Rejects foreign schemas, duplicate keys or lanes, entries newer than
    /// their lane head, and snapshots exceeding the configured bound.
    pub fn restore(
        snapshot: OutboxSnapshot,
        limits: OutboxLimits,
    ) -> Result<Self, ProjectionError> {
        let mut outbox = Self::new(limits)?;
        if snapshot.schema != OUTBOX_SNAPSHOT_SCHEMA || snapshot.entries.len() > limits.max_entries
        {
            return Err(ProjectionError::InvalidSnapshot);
        }
        for record in snapshot.lanes {
            let index = (record.forge, record.repository, record.lane);
            let head = LaneHead {
                revision_sha: record.revision_sha,
                generation: record.generation,
            };
            if outbox.lanes.insert(index, head).is_some() {
                return Err(ProjectionError::InvalidSnapshot);
            }
        }
        for entry in snapshot.entries {
            let index = (
                entry.update.key.forge,
                entry.update.key.repository.clone(),
                entry.update.lane,
            );
            let within_lane = outbox
                .lanes
                .get(&index)
                .is_some_and(|head| entry.update.version.generation <= head.generation);
            if !within_lane
                || outbox
                    .entries
                    .insert(entry.update.key.clone(), entry)
                    .is_some()
            {
                return Err(ProjectionError::InvalidSnapshot);
            }
        }
        for record in snapshot.rate_limits {
            if outbox
                .rate_limited_until
                .insert(record.forge, record.until_ms)
                .is_some()
            {
                return Err(ProjectionError::InvalidSnapshot);
            }
        }
        Ok(outbox)
    }
}
