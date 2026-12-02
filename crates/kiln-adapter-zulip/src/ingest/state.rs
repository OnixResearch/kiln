//! Intake constants, error type, projection record, and bounded deduplicator.

/// Domain separation tag for deterministic Zulip intake BLAKE3 identities.
pub const ZULIP_INTAKE_IDENTITY_DOMAIN: &[u8] = b"kiln.zulip.intake.v1";
pub const MAX_INTAKE_TITLE_BYTES: usize = 200;
pub const MAX_INTAKE_OUTCOME_BYTES: usize = 4_000;
pub const MAX_PERMITTED_PATHS: usize = 32;

/// Pure Zulip intake error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IntakeError {
    Unauthorized { sender: String },
    MissingRepository,
    InvalidRepository(String),
    InvalidMetadata { field: &'static str, detail: String },
    SecretRejected,
    IdentityFailed(String),
}

impl std::fmt::Display for IntakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unauthorized { sender } => {
                write!(f, "intake sender `{sender}` is not allowlisted")
            }
            Self::MissingRepository => f.write_str(
                "intake message must specify repository (`repo: owner/repo`, `[owner/repo]` topic prefix, or `default_intake_repo`)",
            ),
            Self::InvalidRepository(err) => write!(f, "invalid intake repository: {err}"),
            Self::InvalidMetadata { field, detail } => {
                write!(f, "invalid intake {field}: {detail}")
            }
            Self::SecretRejected => {
                f.write_str("intake message contains forbidden secret material and was rejected")
            }
            Self::IdentityFailed(err) => write!(f, "failed to compute intake identity: {err}"),
        }
    }
}

impl std::error::Error for IntakeError {}

/// Pure projection of one Zulip intake thread message into a Kiln work admission request.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ZulipIntakeProjection {
    pub external_ref: kiln_types::ExternalRef,
    pub content_id: kiln_types::ContentId,
    pub actor: String,
    pub stream: String,
    pub topic: String,
    pub request: kiln_fleet_core::wire_types::WorkAdmitRequest,
}

/// Bounded idempotent deduplicator keyed by `(ExternalRef native_id, ContentId)`
/// preventing duplicate `POST /v1/work/admit` submissions on replayed events.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IntakeDeduplicator {
    capacity: u32,
    count: u32,
    order: std::collections::VecDeque<(String, String)>,
    seen: std::collections::BTreeSet<(String, String)>,
}

impl IntakeDeduplicator {
    #[must_use]
    pub fn new(capacity: u32) -> Self {
        Self {
            capacity: capacity.max(1),
            count: 0,
            order: std::collections::VecDeque::new(),
            seen: std::collections::BTreeSet::new(),
        }
    }

    /// Return `true` when this projection has not been admitted yet and record it.
    pub fn admit(&mut self, projection: &ZulipIntakeProjection) -> bool {
        let key = (
            projection.external_ref.native_id.as_str().to_owned(),
            projection.content_id.as_str().to_owned(),
        );
        if !self.seen.insert(key.clone()) {
            return false;
        }
        self.order.push_back(key);
        self.count = self.count.saturating_add(1);
        while self.count > self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.seen.remove(&evicted);
                self.count = self.count.saturating_sub(1);
            } else {
                break;
            }
        }
        true
    }
}

pub(super) fn truncate_clean(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = 0;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    input.get(..end).unwrap_or("").trim().to_owned()
}
