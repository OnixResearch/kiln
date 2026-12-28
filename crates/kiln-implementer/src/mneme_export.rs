//! Bounded, BLAKE3-keyed, credential-redacted Mneme export records for Kiln
//! decisions, drift/finalizer postmortems, and Cairn qualification receipts.
//!
//! Every exported record is keyed by its domain-separated BLAKE3 `ContentId`,
//! bounded by [`MAX_MNEME_RECORD_BYTES`], stripped of tokens/credentials/PEM
//! keys/secret environment values prior to emission, and explicitly marked as
//! untrusted historical recall context carrying zero claim or merge authority.
// r[impl kiln.eco.fleet.mneme_memory]
// r[impl kiln.eco.fleet.mneme_memory.secret_redaction]

use std::collections::BTreeMap;

use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

/// Schema identifier for exported Mneme records.
pub const MNEME_EXPORT_SCHEMA: &str = "kiln.mneme-export.v1";
/// Domain tag used to derive deterministic BLAKE3 record keys.
pub const MNEME_EXPORT_KEY_DOMAIN: &str = "kiln.mneme.export.v1";
/// Maximum serialized byte size of one exported Mneme record (`16 KiB`).
pub const MAX_MNEME_RECORD_BYTES: usize = 16 * 1_024;
/// Maximum number of metadata entries admitted in a single record.
pub const MAX_MNEME_METADATA_ENTRIES: usize = 32;
/// Canonical redaction marker substituted for scrubbed secret fragments.
pub const REDACTED_MARKER: &str = "[REDACTED]";

const FORBIDDEN_SECRET_MARKERS: &[&str] = &[
    "ghp_",
    "github_pat_",
    "SECRETSPEC_",
    "-----BEGIN ",
    "PRIVATE KEY",
    "Authorization:",
    "X-Api-Key:",
    "Bearer ",
    "PASSWORD=",
    "TOKEN=",
    "SECRET=",
];

/// Category of Kiln lifecycle outcome exported to Mneme.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MnemeExportKind {
    DecisionResolution,
    DriftPostmortem,
    FinalizerPostmortem,
    CairnQualificationReceipt,
}

impl MnemeExportKind {
    /// Stable canonical tag mixed into the BLAKE3 record key.
    #[must_use]
    pub const fn as_tag(self) -> &'static str {
        match self {
            Self::DecisionResolution => "decision_resolution",
            Self::DriftPostmortem => "drift_postmortem",
            Self::FinalizerPostmortem => "finalizer_postmortem",
            Self::CairnQualificationReceipt => "cairn_qualification_receipt",
        }
    }
}

/// Raw, unredacted export draft supplied by a Kiln shell after a terminal transition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MnemeExportDraft {
    pub kind: MnemeExportKind,
    pub repository: String,
    pub scope: String,
    pub subject_identity: ContentId,
    pub summary: String,
    pub recorded_at_ms: u64,
    pub metadata: BTreeMap<String, String>,
}

/// Bounded, BLAKE3-keyed, redacted Mneme record ready for external persistence or recall.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MnemeExportRecord {
    pub schema: String,
    pub key: ContentId,
    pub kind: MnemeExportKind,
    pub repository: String,
    pub scope: String,
    pub subject_identity: ContentId,
    pub summary: String,
    pub recorded_at_ms: u64,
    pub metadata: BTreeMap<String, String>,
    /// Always `true`: recalled records are untrusted historical context granting
    /// zero claim, deploy, or merge authority.
    pub untrusted_historical_context: bool,
    pub redactions_applied: u32,
}

/// Deterministically scrub bearer tokens, forge tokens, `SecretSpec` variables,
/// auth headers, PEM blocks, and raw `KEY=VALUE` secret assignments from `input`.
///
/// Returns `(scrubbed_text, redaction_count)`.
// r[impl kiln.eco.fleet.mneme_memory.secret_redaction]
#[must_use]
pub fn scrub_mneme_text(input: &str) -> (String, u32) {
    let mut redactions: u32 = 0;
    let mut out_lines = Vec::new();
    let mut in_pem_block = false;

    for raw_line in input.lines() {
        let trimmed = raw_line.trim();
        if trimmed.contains("-----BEGIN ") && trimmed.contains("KEY-----") {
            in_pem_block = true;
            redactions = redactions.saturating_add(1);
            out_lines.push(REDACTED_MARKER.to_owned());
            continue;
        }
        if in_pem_block {
            if trimmed.contains("-----END ") && trimmed.contains("KEY-----") {
                in_pem_block = false;
            }
            continue;
        }

        let lowered = raw_line.to_ascii_lowercase();
        if lowered.contains("authorization:")
            || lowered.contains("x-api-key:")
            || raw_line.contains("SECRETSPEC_")
            || is_sensitive_env_line(raw_line)
        {
            redactions = redactions.saturating_add(1);
            out_lines.push(REDACTED_MARKER.to_owned());
            continue;
        }

        let mut words = Vec::new();
        let mut redact_next = false;
        for token in raw_line.split_whitespace() {
            if redact_next {
                redactions = redactions.saturating_add(1);
                words.push(REDACTED_MARKER.to_owned());
                redact_next = false;
                continue;
            }
            if token.eq_ignore_ascii_case("bearer") {
                words.push("Bearer".to_owned());
                redact_next = true;
                continue;
            }
            if is_secret_token(token) {
                redactions = redactions.saturating_add(1);
                words.push(REDACTED_MARKER.to_owned());
            } else {
                words.push(token.to_owned());
            }
        }
        out_lines.push(words.join(" "));
    }

    let joined = out_lines.join("\n");
    (joined, redactions)
}

fn is_sensitive_env_line(line: &str) -> bool {
    let Some((lhs, _)) = line.split_once('=') else {
        return false;
    };
    let upper = lhs.trim().to_ascii_uppercase();
    upper.contains("SECRET")
        || upper.contains("TOKEN")
        || upper.contains("PASSWORD")
        || upper.contains("API_KEY")
        || upper.contains("PRIVATE_KEY")
}

fn is_secret_token(token: &str) -> bool {
    let stripped = token.trim_matches(|ch: char| matches!(ch, '"' | '\'' | ',' | ';' | ')' | '('));
    stripped.starts_with("ghp_")
        || stripped.starts_with("github_pat_")
        || stripped.starts_with("gho_")
        || stripped.starts_with("ghs_")
        || stripped.starts_with("sk-")
        || stripped.contains("SECRETSPEC_")
}

/// Verify that a serialized Mneme payload contains no unredacted secret markers.
///
/// # Errors
/// Returns a diagnostic naming the first forbidden marker detected.
// r[impl kiln.eco.fleet.mneme_memory.secret_redaction]
pub fn verify_redacted_payload(serialized: &str) -> Result<(), String> {
    for marker in FORBIDDEN_SECRET_MARKERS {
        if *marker == "Bearer " {
            let mut rest = serialized;
            while let Some(pos) = rest.find("Bearer ") {
                let after = rest
                    .get(pos.saturating_add("Bearer ".len())..)
                    .unwrap_or("");
                if !after.starts_with(REDACTED_MARKER) {
                    return Err("unredacted Bearer token detected in Mneme export".to_owned());
                }
                rest = after;
            }
            continue;
        }
        if serialized.contains(marker) {
            return Err(format!(
                "unredacted secret marker `{marker}` detected in Mneme export"
            ));
        }
    }
    Ok(())
}

/// Build a bounded, BLAKE3-keyed, credential-redacted [`MnemeExportRecord`].
///
/// Metadata keys mentioning secret/token/password/env are dropped entirely; all
/// remaining text fields pass through [`scrub_mneme_text`], and the serialized
/// JSON is verified against [`MAX_MNEME_RECORD_BYTES`] and [`verify_redacted_payload`].
///
/// # Errors
/// Returns a diagnostic if repository/scope are empty, metadata exceeds caps,
/// serialized output exceeds [`MAX_MNEME_RECORD_BYTES`], or residual secret markers remain.
// r[impl kiln.eco.fleet.mneme_memory]
// r[impl kiln.eco.fleet.mneme_memory.secret_redaction]
pub fn build_mneme_export_record(draft: &MnemeExportDraft) -> Result<MnemeExportRecord, String> {
    if draft.repository.trim().is_empty() || draft.scope.trim().is_empty() {
        return Err("Mneme export requires non-empty repository and scope".to_owned());
    }
    if draft.metadata.len() > MAX_MNEME_METADATA_ENTRIES {
        return Err(format!(
            "Mneme export metadata count ({}) exceeds bound ({MAX_MNEME_METADATA_ENTRIES})",
            draft.metadata.len()
        ));
    }

    let (summary, mut redactions) = scrub_mneme_text(&draft.summary);
    let mut metadata = BTreeMap::new();
    for (key, value) in &draft.metadata {
        let upper_key = key.to_ascii_uppercase();
        if upper_key.contains("SECRET")
            || upper_key.contains("TOKEN")
            || upper_key.contains("PASSWORD")
            || upper_key.contains("ENV")
            || upper_key.contains("AUTH")
            || upper_key.contains("KEY")
        {
            redactions = redactions.saturating_add(1);
            continue;
        }
        let (clean_value, count) = scrub_mneme_text(value);
        redactions = redactions.saturating_add(count);
        metadata.insert(key.clone(), clean_value);
    }

    let key = derive_mneme_record_key(
        draft.kind,
        &draft.repository,
        &draft.scope,
        &draft.subject_identity,
        &summary,
        &metadata,
    )?;

    let record = MnemeExportRecord {
        schema: MNEME_EXPORT_SCHEMA.to_owned(),
        key,
        kind: draft.kind,
        repository: draft.repository.clone(),
        scope: draft.scope.clone(),
        subject_identity: draft.subject_identity.clone(),
        summary,
        recorded_at_ms: draft.recorded_at_ms,
        metadata,
        untrusted_historical_context: true,
        redactions_applied: redactions,
    };

    let encoded =
        serde_json::to_string(&record).map_err(|err| format!("Mneme encode failed: {err}"))?;
    if encoded.len() > MAX_MNEME_RECORD_BYTES {
        return Err(format!(
            "Mneme export record ({} bytes) exceeds bound ({MAX_MNEME_RECORD_BYTES})",
            encoded.len()
        ));
    }
    verify_redacted_payload(&encoded)?;
    Ok(record)
}

fn derive_mneme_record_key(
    kind: MnemeExportKind,
    repository: &str,
    scope: &str,
    subject_identity: &ContentId,
    summary: &str,
    metadata: &BTreeMap<String, String>,
) -> Result<ContentId, String> {
    let mut hasher = blake3::Hasher::new();
    for part in [
        MNEME_EXPORT_KEY_DOMAIN.as_bytes(),
        kind.as_tag().as_bytes(),
        repository.as_bytes(),
        scope.as_bytes(),
        subject_identity.as_str().as_bytes(),
        summary.as_bytes(),
    ] {
        let len =
            u64::try_from(part.len()).map_err(|_| "Mneme key field length overflow".to_owned())?;
        hasher.update(&len.to_le_bytes());
        hasher.update(part);
    }
    for (k, v) in metadata {
        let k_len = u64::try_from(k.len()).map_err(|_| "Mneme key overflow".to_owned())?;
        let v_len = u64::try_from(v.len()).map_err(|_| "Mneme value overflow".to_owned())?;
        hasher.update(&k_len.to_le_bytes());
        hasher.update(k.as_bytes());
        hasher.update(&v_len.to_le_bytes());
        hasher.update(v.as_bytes());
    }
    ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string())
        .map_err(|err| format!("invalid Mneme BLAKE3 key: {err:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cid(byte: u8) -> ContentId {
        ContentId::from_blake3_hex(format!("{byte:02x}").repeat(32))
            .unwrap_or_else(|e| unreachable!("{e:?}"))
    }

    // r[verify kiln.eco.fleet.mneme_memory]
    // r[verify kiln.eco.fleet.mneme_memory.secret_redaction]
    #[test]
    fn mneme_export_derives_stable_blake3_keys_and_scrubs_all_credential_classes() {
        let draft = MnemeExportDraft {
            kind: MnemeExportKind::FinalizerPostmortem,
            repository: "OnixResearch/kiln".to_owned(),
            scope: "crates/kiln-fleet".to_owned(),
            subject_identity: sample_cid(0xab),
            summary: concat!(
                "Finalizer stuck on aspen3\n",
                "Authorization: Bearer tok_super_secret_123\n",
                "Failed using Bearer raw-inline-token and ghp_abcd1234567890\n",
                "SECRETSPEC_GITHUB=leaked_value\n",
                "-----BEGIN PRIVATE KEY-----\n",
                "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgw\n",
                "-----END PRIVATE KEY-----\n",
                "Recovered after operator force-clear"
            )
            .to_owned(),
            recorded_at_ms: 1_795_042_860_000,
            metadata: BTreeMap::from([
                ("host".to_owned(), "aspen3".to_owned()),
                ("raw_env".to_owned(), "HOME=/root SECRET=xyz".to_owned()),
                ("api_token".to_owned(), "github_pat_9999".to_owned()),
                (
                    "note".to_owned(),
                    "saw github_pat_leak99 in stderr".to_owned(),
                ),
            ]),
        };

        let record = build_mneme_export_record(&draft).unwrap_or_else(|e| unreachable!("{e:?}"));
        let repeat = build_mneme_export_record(&draft).unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(record.key, repeat.key);
        assert_eq!(record.schema, MNEME_EXPORT_SCHEMA);
        assert!(record.untrusted_historical_context);
        assert!(record.redactions_applied >= 6);
        assert!(!record.metadata.contains_key("raw_env"));
        assert!(!record.metadata.contains_key("api_token"));

        let encoded = serde_json::to_string(&record).unwrap_or_else(|e| unreachable!("{e:?}"));
        for leaked in [
            "tok_super_secret_123",
            "raw-inline-token",
            "ghp_abcd1234567890",
            "leaked_value",
            "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgw",
            "github_pat_9999",
            "github_pat_leak99",
        ] {
            assert!(
                !encoded.contains(leaked),
                "leaked secret `{leaked}` found in Mneme export: {encoded}"
            );
        }
        assert!(verify_redacted_payload(&encoded).is_ok());

        // Different export kind produces a distinct BLAKE3 key.
        let mut other_kind = draft;
        other_kind.kind = MnemeExportKind::CairnQualificationReceipt;
        let other =
            build_mneme_export_record(&other_kind).unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_ne!(record.key, other.key);
    }

    // r[verify kiln.eco.fleet.mneme_memory.secret_redaction]
    #[test]
    fn mneme_export_rejects_oversized_records_and_unredacted_payload_verification_fails_closed() {
        let oversized = MnemeExportDraft {
            kind: MnemeExportKind::DecisionResolution,
            repository: "OnixResearch/kiln".to_owned(),
            scope: "crates/kiln-core".to_owned(),
            subject_identity: sample_cid(0x01),
            summary: "a".repeat(MAX_MNEME_RECORD_BYTES + 128),
            recorded_at_ms: 100,
            metadata: BTreeMap::new(),
        };
        assert!(build_mneme_export_record(&oversized).is_err());

        // Negative verification: raw secrets fail verify_redacted_payload closed.
        assert!(verify_redacted_payload(r#"{"summary":"Bearer secret123"}"#).is_err());
        assert!(verify_redacted_payload(r#"{"summary":"ghp_12345"}"#).is_err());
        assert!(verify_redacted_payload(r#"{"summary":"SECRETSPEC_KEY=1"}"#).is_err());
        assert!(verify_redacted_payload(r#"{"summary":"Bearer [REDACTED]"}"#).is_ok());
    }
}
