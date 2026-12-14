//! Deterministic BLAKE3 content identities for Linear issues and blockers.

/// Deterministic BLAKE3 `ContentId` representing an unresolved Linear blocker issue.
pub fn linear_blocker_dependency_id(
    repository: &str,
    blocker_identifier: &str,
) -> kiln_provider_api::PortResult<kiln_types::ContentId> {
    let mut encoder = CanonicalEncoder::new();
    encoder.push_field(crate::intake::LINEAR_BLOCKER_DEPENDENCY_DOMAIN)?;
    encoder.push_field(&repository.to_ascii_lowercase())?;
    encoder.push_field(blocker_identifier)?;
    encoder.finish(
        "linear_blocker_identity",
        "issue.blockedBy",
        "blocker dependency identity could not be encoded",
    )
}

/// Compute the deterministic BLAKE3 `version` digest over canonicalized Linear issue bytes.
pub fn canonical_issue_version(
    issue: &crate::intake::LinearIssue,
    updated_at_ms: u64,
) -> kiln_provider_api::PortResult<kiln_types::ContentId> {
    let mut encoder = CanonicalEncoder::new();
    encoder.push_field(crate::intake::LINEAR_ISSUE_VERSION_DOMAIN)?;
    encoder.push_field(&issue.id)?;
    encoder.push_field(&issue.identifier)?;
    encoder.push_field(issue.title.trim())?;
    encoder.push_field(issue.description.as_deref().unwrap_or(""))?;
    encoder.push_byte(issue.priority);
    encoder.push_field(&issue.state.state_type)?;
    encoder.push_field(&issue.state.name)?;
    if let Some(team) = &issue.team {
        encoder.push_byte(1);
        encoder.push_field(&team.id)?;
        encoder.push_field(&team.key)?;
    } else {
        encoder.push_byte(0);
    }
    encode_labels(&mut encoder, &issue.labels)?;
    encode_blockers(&mut encoder, &issue.blocked_by)?;
    encoder.push_field(issue.url.as_deref().unwrap_or(""))?;
    encoder.push_field(issue.branch_name.as_deref().unwrap_or(""))?;
    encoder.push_u64(updated_at_ms);
    encoder.finish(
        "linear_issue_version",
        "issue",
        "Linear issue version identity could not be encoded",
    )
}

fn encode_sorted_unique<T: Ord>(
    encoder: &mut CanonicalEncoder,
    mut items: Vec<T>,
    field: &str,
    bound_err: &str,
    mut encode_item: impl FnMut(&mut CanonicalEncoder, T) -> kiln_provider_api::PortResult<()>,
) -> kiln_provider_api::PortResult<()> {
    items.sort_unstable();
    items.dedup();
    let count = u32::try_from(items.len())
        .map_err(|_| crate::domain("linear_issue_encoding", field, bound_err))?;
    encoder.push_u32(count);
    for item in items {
        encode_item(encoder, item)?;
    }
    Ok(())
}

fn encode_labels(
    encoder: &mut CanonicalEncoder,
    raw_labels: &[String],
) -> kiln_provider_api::PortResult<()> {
    encode_sorted_unique(
        encoder,
        raw_labels.iter().map(String::as_str).collect(),
        "issue.labels",
        "Linear issue labels exceed encoding bound",
        CanonicalEncoder::push_field,
    )
}

fn encode_blockers(
    encoder: &mut CanonicalEncoder,
    raw_blockers: &[crate::intake::LinearBlockerRef],
) -> kiln_provider_api::PortResult<()> {
    encode_sorted_unique(
        encoder,
        raw_blockers.iter().collect(),
        "issue.blockedBy",
        "Linear issue blockers exceed encoding bound",
        |enc, blocker| {
            enc.push_field(&blocker.identifier)?;
            enc.push_field(blocker.state_type.as_deref().unwrap_or(""))
        },
    )
}

struct CanonicalEncoder {
    bytes: Vec<u8>,
}

impl CanonicalEncoder {
    fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    fn push_byte(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn push_u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    fn push_u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    fn push_field(&mut self, value: &str) -> kiln_provider_api::PortResult<()> {
        let length = u32::try_from(value.len()).map_err(|_| {
            crate::domain(
                "linear_issue_encoding",
                "issue",
                "Linear issue field exceeds canonical encoding bound",
            )
        })?;
        self.push_u32(length);
        self.bytes.extend_from_slice(value.as_bytes());
        Ok(())
    }

    fn finish(
        self,
        code: &str,
        field: &str,
        message: &str,
    ) -> kiln_provider_api::PortResult<kiln_types::ContentId> {
        kiln_types::ContentId::from_blake3_hex(blake3::hash(&self.bytes).to_hex().to_string())
            .map_err(|_| crate::domain(code, field, message))
    }
}
