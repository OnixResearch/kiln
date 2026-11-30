//! Pure `no_std + alloc` read-only control-plane DTOs and JSON projections for the
//! five `nixbot`/`root` operator surfaces:
//! - Scoped API tokens (`GET /v1/tokens`)
//! - Untrusted PR approvals (`GET /v1/approvals/pending`)
//! - Self-healing remediation dry-run plans (`POST /v1/remediate/plan`)
//! - OIDC/UCAN workload identity discovery & JWKS (`/.well-known/openid-configuration`, `/.well-known/jwks.json`)
//!
//! Security invariant: UI projections NEVER store plaintext bearer tokens,
//! signing keys, or raw BLAKE3 token digests.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::fleet_snapshot::{JsonValue, matches_filter, parse_json};

/// Read-only projection of one scoped API token (`GET /v1/tokens`).
///
/// Deliberately omits plaintext secrets and BLAKE3 digests so UI state never holds secret material.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ApiTokenSummary {
    pub token_id: String,
    pub label: String,
    pub owner: String,
    pub role: String,
    #[serde(default)]
    pub allowed_repos: Vec<String>,
    pub created_ms: u64,
    pub expires_ms: u64,
    #[serde(default)]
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
        matches_filter(&self.token_id, filter)
            || matches_filter(&self.label, filter)
            || matches_filter(&self.owner, filter)
            || matches_filter(&self.role, filter)
            || self
                .allowed_repos
                .iter()
                .any(|repo| matches_filter(repo, filter))
    }
}

/// Read-only projection of a candidate-bound untrusted PR approval (`GET /v1/approvals/pending`).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PrApprovalSummary {
    pub approval_id: String,
    pub repository: String,
    pub pull_request_number: u64,
    pub candidate_id: String,
    pub revision: String,
    pub author: String,
    pub status: String,
    #[serde(default)]
    pub decided_by: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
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
        matches_filter(&self.approval_id, filter)
            || matches_filter(&self.repository, filter)
            || matches_filter(&self.candidate_id, filter)
            || matches_filter(&self.revision, filter)
            || matches_filter(&self.author, filter)
            || matches_filter(&self.status, filter)
    }
}

/// Read-only projection of one self-healing CI remediation decision (`POST /v1/remediate/plan`).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemediationSummary {
    pub fingerprint: String,
    pub repository: String,
    pub branch: String,
    pub action_kind: String,
    pub reason: String,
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
        matches_filter(&self.fingerprint, filter)
            || matches_filter(&self.repository, filter)
            || matches_filter(&self.branch, filter)
            || matches_filter(&self.action_kind, filter)
            || matches_filter(&self.reason, filter)
    }
}

/// Read-only projection of OIDC/UCAN workload identity discovery & JWKS metadata.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkloadIdentitySummary {
    pub issuer: String,
    pub active_kid: String,
    pub key_count: usize,
    #[serde(default)]
    pub allowed_audiences: Vec<String>,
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
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ControlPlaneProjection {
    #[serde(default)]
    pub tokens: Vec<ApiTokenSummary>,
    #[serde(default)]
    pub approvals: Vec<PrApprovalSummary>,
    #[serde(default)]
    pub remediations: Vec<RemediationSummary>,
    #[serde(default)]
    pub workload_identity: Option<WorkloadIdentitySummary>,
}

impl ControlPlaneProjection {
    /// Return tokens matching `filter`.
    #[must_use]
    pub fn filtered_tokens(&self, filter: &str) -> Vec<&ApiTokenSummary> {
        self.tokens.iter().filter(|t| t.matches(filter)).collect()
    }

    /// Return count of active (unrevoked and unexpired) tokens at `now_ms`.
    #[must_use]
    pub fn active_token_count(&self, now_ms: u64) -> usize {
        self.tokens
            .iter()
            .filter(|t| t.is_active_at(now_ms))
            .count()
    }

    /// Return approvals currently in `pending` state.
    #[must_use]
    pub fn pending_approvals(&self) -> Vec<&PrApprovalSummary> {
        self.approvals.iter().filter(|a| a.is_pending()).collect()
    }

    /// Return approvals matching `filter`.
    #[must_use]
    pub fn filtered_approvals(&self, filter: &str) -> Vec<&PrApprovalSummary> {
        self.approvals
            .iter()
            .filter(|a| a.matches(filter))
            .collect()
    }

    /// Return remediations matching `filter`.
    #[must_use]
    pub fn filtered_remediations(&self, filter: &str) -> Vec<&RemediationSummary> {
        self.remediations
            .iter()
            .filter(|r| r.matches(filter))
            .collect()
    }
}

fn parse_string_array(value: Option<&JsonValue>) -> Vec<String> {
    value
        .and_then(JsonValue::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(JsonValue::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Parse `GET /v1/tokens` JSON into read-only [`ApiTokenSummary`] records.
///
/// Any `digest_blake3`, `plaintext`, or `token` fields in the payload are intentionally ignored.
#[must_use]
pub fn parse_tokens_json(raw: &str) -> Vec<ApiTokenSummary> {
    let Ok(value) = parse_json(raw) else {
        return Vec::new();
    };
    let Some(rows) = value.get("tokens").and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let token_id = row.get("token_id").and_then(JsonValue::as_str)?.to_string();
            if token_id.is_empty() {
                return None;
            }
            let label = row
                .get("label")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let owner = row
                .get("owner")
                .and_then(JsonValue::as_str)
                .unwrap_or("unknown")
                .to_string();
            let role = row
                .get("role")
                .and_then(JsonValue::as_str)
                .unwrap_or("read_only")
                .to_string();
            let allowed_repos = parse_string_array(row.get("allowed_repos"));
            let created_ms = row
                .get("created_ms")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0);
            let expires_ms = row
                .get("expires_ms")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0);
            let revoked_at_ms = row.get("revoked_at_ms").and_then(JsonValue::as_u64);
            Some(ApiTokenSummary {
                token_id,
                label,
                owner,
                role,
                allowed_repos,
                created_ms,
                expires_ms,
                revoked_at_ms,
            })
        })
        .collect()
}

/// Parse `GET /v1/approvals/pending` (or approval list) JSON into [`PrApprovalSummary`] records.
#[must_use]
pub fn parse_approvals_json(raw: &str) -> Vec<PrApprovalSummary> {
    let Ok(value) = parse_json(raw) else {
        return Vec::new();
    };
    let Some(rows) = value.get("approvals").and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let approval_id = row
                .get("approval_id")
                .and_then(JsonValue::as_str)?
                .to_string();
            if approval_id.is_empty() {
                return None;
            }
            let repository = row
                .get("repository")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let pull_request_number = row
                .get("pull_request_number")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0);
            let candidate_id = row
                .get("candidate_id")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let revision = row
                .get("revision")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let author = row
                .get("author")
                .and_then(JsonValue::as_str)
                .unwrap_or("unknown")
                .to_string();
            let status = row
                .get("status")
                .and_then(JsonValue::as_str)
                .unwrap_or("pending")
                .to_string();
            let decided_by = row
                .get("decided_by")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let reason = row
                .get("reason")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            Some(PrApprovalSummary {
                approval_id,
                repository,
                pull_request_number,
                candidate_id,
                revision,
                author,
                status,
                decided_by,
                reason,
            })
        })
        .collect()
}

/// Parse a `POST /v1/remediate/plan` tagged `RemediationDecision` payload into a [`RemediationSummary`].
#[must_use]
pub fn parse_remediation_decision_json(
    raw: &str,
    fallback_repository: &str,
    fallback_branch: &str,
) -> Option<RemediationSummary> {
    let value = parse_json(raw).ok()?;
    let decision = value.get("decision").unwrap_or(&value);
    let outcome = decision.get("outcome").and_then(JsonValue::as_str)?;
    let fingerprint = decision
        .get("fingerprint")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let repository = decision
        .get("repository")
        .and_then(JsonValue::as_str)
        .unwrap_or(fallback_repository)
        .to_string();
    let branch = decision
        .get("branch")
        .and_then(JsonValue::as_str)
        .unwrap_or(fallback_branch)
        .to_string();
    let (reason, attempt_number) = match outcome {
        "disabled" => (String::from("remediation disabled by policy"), 0),
        "branch_not_eligible" => (
            format!("branch '{branch}' is outside auto_remediate_branches"),
            0,
        ),
        "skip_active_duplicate" => {
            let active = decision
                .get("active_candidate_id")
                .and_then(JsonValue::as_str)
                .unwrap_or("unknown");
            (
                format!("active remediation already running for {active}"),
                0,
            )
        }
        "defer_cooldown" => {
            let retry_after = decision
                .get("retry_after_ms")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0);
            (format!("cooldown active; retry after {retry_after}ms"), 0)
        }
        "enqueue_repair_work" => {
            let summary = decision
                .get("prompt_summary")
                .and_then(JsonValue::as_str)
                .unwrap_or("repair work enqueued")
                .to_string();
            let attempt = decision
                .get("attempt_number")
                .and_then(JsonValue::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(1);
            (summary, attempt)
        }
        "escalate_operator" => {
            let why = decision
                .get("reason")
                .and_then(JsonValue::as_str)
                .unwrap_or("operator escalation required")
                .to_string();
            let exhausted = decision
                .get("attempts_exhausted")
                .and_then(JsonValue::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            (why, exhausted)
        }
        _ => return None,
    };
    Some(RemediationSummary {
        fingerprint,
        repository,
        branch,
        action_kind: outcome.to_string(),
        reason,
        attempt_number,
    })
}

/// Parse OIDC discovery (`/.well-known/openid-configuration`) and JWKS (`/.well-known/jwks.json`)
/// payloads into a read-only [`WorkloadIdentitySummary`].
///
/// Fails closed (returns `None`) if the issuer is empty or no valid JWK with a `kid` is present.
#[must_use]
pub fn parse_workload_identity_json(
    discovery_raw: &str,
    jwks_raw: &str,
    allowed_audiences: Vec<String>,
) -> Option<WorkloadIdentitySummary> {
    let discovery = parse_json(discovery_raw).ok()?;
    let jwks = parse_json(jwks_raw).ok()?;
    let issuer = discovery
        .get("issuer")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let keys = jwks.get("keys").and_then(JsonValue::as_array)?;
    if keys.is_empty() {
        return None;
    }
    let active_kid = keys
        .iter()
        .find_map(|key| key.get("kid").and_then(JsonValue::as_str))
        .filter(|kid| !kid.is_empty())?
        .to_string();
    Some(WorkloadIdentitySummary {
        issuer,
        active_kid,
        key_count: keys.len(),
        allowed_audiences,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::vec;
    use core::fmt;
    use serde::de::{self, IntoDeserializer, MapAccess, SeqAccess, Visitor};
    use serde::ser;

    /// Minimal `#![no_std]` in-memory value tree for proving real `Serialize` + `Deserialize`
    /// roundtrips without pulling `serde_json` into `kiln-ui-core`.
    #[derive(Clone, Debug, Eq, PartialEq)]
    enum TestVal {
        Null,
        Bool(bool),
        U64(u64),
        I64(i64),
        Str(String),
        Seq(Vec<TestVal>),
        Map(BTreeMap<String, TestVal>),
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    struct TestSerdeErr(String);

    impl fmt::Display for TestSerdeErr {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl core::error::Error for TestSerdeErr {}

    impl ser::Error for TestSerdeErr {
        fn custom<T: fmt::Display>(msg: T) -> Self {
            Self(format!("{msg}"))
        }
    }

    impl de::Error for TestSerdeErr {
        fn custom<T: fmt::Display>(msg: T) -> Self {
            Self(format!("{msg}"))
        }
    }

    struct ValSerializer;

    struct SeqSer {
        items: Vec<TestVal>,
    }

    struct MapSer {
        map: BTreeMap<String, TestVal>,
        pending_key: Option<String>,
    }

    impl ser::SerializeSeq for SeqSer {
        type Ok = TestVal;
        type Error = TestSerdeErr;

        fn serialize_element<T: ?Sized + Serialize>(
            &mut self,
            value: &T,
        ) -> Result<(), Self::Error> {
            self.items.push(value.serialize(ValSerializer)?);
            Ok(())
        }

        fn end(self) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Seq(self.items))
        }
    }

    impl ser::SerializeTuple for SeqSer {
        type Ok = TestVal;
        type Error = TestSerdeErr;

        fn serialize_element<T: ?Sized + Serialize>(
            &mut self,
            value: &T,
        ) -> Result<(), Self::Error> {
            self.items.push(value.serialize(ValSerializer)?);
            Ok(())
        }

        fn end(self) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Seq(self.items))
        }
    }

    impl ser::SerializeTupleStruct for SeqSer {
        type Ok = TestVal;
        type Error = TestSerdeErr;

        fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
            self.items.push(value.serialize(ValSerializer)?);
            Ok(())
        }

        fn end(self) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Seq(self.items))
        }
    }

    impl ser::SerializeTupleVariant for SeqSer {
        type Ok = TestVal;
        type Error = TestSerdeErr;

        fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
            self.items.push(value.serialize(ValSerializer)?);
            Ok(())
        }

        fn end(self) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Seq(self.items))
        }
    }

    impl ser::SerializeMap for MapSer {
        type Ok = TestVal;
        type Error = TestSerdeErr;

        fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), Self::Error> {
            match key.serialize(ValSerializer)? {
                TestVal::Str(s) => {
                    self.pending_key = Some(s);
                    Ok(())
                }
                _ => Err(TestSerdeErr(String::from("map key must be string"))),
            }
        }

        fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
            let key = self
                .pending_key
                .take()
                .ok_or_else(|| TestSerdeErr(String::from("missing map key")))?;
            self.map.insert(key, value.serialize(ValSerializer)?);
            Ok(())
        }

        fn end(self) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Map(self.map))
        }
    }

    impl ser::SerializeStruct for MapSer {
        type Ok = TestVal;
        type Error = TestSerdeErr;

        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            value: &T,
        ) -> Result<(), Self::Error> {
            self.map
                .insert(key.to_string(), value.serialize(ValSerializer)?);
            Ok(())
        }

        fn end(self) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Map(self.map))
        }
    }

    impl ser::SerializeStructVariant for MapSer {
        type Ok = TestVal;
        type Error = TestSerdeErr;

        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            value: &T,
        ) -> Result<(), Self::Error> {
            self.map
                .insert(key.to_string(), value.serialize(ValSerializer)?);
            Ok(())
        }

        fn end(self) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Map(self.map))
        }
    }

    impl ser::Serializer for ValSerializer {
        type Ok = TestVal;
        type Error = TestSerdeErr;
        type SerializeSeq = SeqSer;
        type SerializeTuple = SeqSer;
        type SerializeTupleStruct = SeqSer;
        type SerializeTupleVariant = SeqSer;
        type SerializeMap = MapSer;
        type SerializeStruct = MapSer;
        type SerializeStructVariant = MapSer;

        fn serialize_bool(self, v: bool) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Bool(v))
        }
        fn serialize_i8(self, v: i8) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::I64(i64::from(v)))
        }
        fn serialize_i16(self, v: i16) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::I64(i64::from(v)))
        }
        fn serialize_i32(self, v: i32) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::I64(i64::from(v)))
        }
        fn serialize_i64(self, v: i64) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::I64(v))
        }
        fn serialize_u8(self, v: u8) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::U64(u64::from(v)))
        }
        fn serialize_u16(self, v: u16) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::U64(u64::from(v)))
        }
        fn serialize_u32(self, v: u32) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::U64(u64::from(v)))
        }
        fn serialize_u64(self, v: u64) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::U64(v))
        }
        fn serialize_f32(self, _v: f32) -> Result<Self::Ok, Self::Error> {
            Err(TestSerdeErr(String::from("f32 unsupported")))
        }
        fn serialize_f64(self, _v: f64) -> Result<Self::Ok, Self::Error> {
            Err(TestSerdeErr(String::from("f64 unsupported")))
        }
        fn serialize_char(self, v: char) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Str(v.to_string()))
        }
        fn serialize_str(self, v: &str) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Str(v.to_string()))
        }
        fn serialize_bytes(self, _v: &[u8]) -> Result<Self::Ok, Self::Error> {
            Err(TestSerdeErr(String::from("bytes unsupported")))
        }
        fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Null)
        }
        fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Self::Ok, Self::Error> {
            value.serialize(self)
        }
        fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Null)
        }
        fn serialize_unit_struct(self, _name: &'static str) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Null)
        }
        fn serialize_unit_variant(
            self,
            _name: &'static str,
            _variant_index: u32,
            variant: &'static str,
        ) -> Result<Self::Ok, Self::Error> {
            Ok(TestVal::Str(variant.to_string()))
        }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            value: &T,
        ) -> Result<Self::Ok, Self::Error> {
            value.serialize(self)
        }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            _variant_index: u32,
            _variant: &'static str,
            value: &T,
        ) -> Result<Self::Ok, Self::Error> {
            value.serialize(self)
        }
        fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
            Ok(SeqSer {
                items: Vec::with_capacity(len.unwrap_or(0)),
            })
        }
        fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Self::Error> {
            Ok(SeqSer {
                items: Vec::with_capacity(len),
            })
        }
        fn serialize_tuple_struct(
            self,
            _name: &'static str,
            len: usize,
        ) -> Result<Self::SerializeTupleStruct, Self::Error> {
            Ok(SeqSer {
                items: Vec::with_capacity(len),
            })
        }
        fn serialize_tuple_variant(
            self,
            _name: &'static str,
            _variant_index: u32,
            _variant: &'static str,
            len: usize,
        ) -> Result<Self::SerializeTupleVariant, Self::Error> {
            Ok(SeqSer {
                items: Vec::with_capacity(len),
            })
        }
        fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
            Ok(MapSer {
                map: BTreeMap::new(),
                pending_key: None,
            })
        }
        fn serialize_struct(
            self,
            _name: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeStruct, Self::Error> {
            Ok(MapSer {
                map: BTreeMap::new(),
                pending_key: None,
            })
        }
        fn serialize_struct_variant(
            self,
            _name: &'static str,
            _variant_index: u32,
            _variant: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeStructVariant, Self::Error> {
            Ok(MapSer {
                map: BTreeMap::new(),
                pending_key: None,
            })
        }
    }

    struct ValSeqDe(alloc::vec::IntoIter<TestVal>);

    impl<'de> SeqAccess<'de> for ValSeqDe {
        type Error = TestSerdeErr;

        fn next_element_seed<T: de::DeserializeSeed<'de>>(
            &mut self,
            seed: T,
        ) -> Result<Option<T::Value>, Self::Error> {
            match self.0.next() {
                Some(v) => seed.deserialize(v).map(Some),
                None => Ok(None),
            }
        }
    }

    struct ValMapDe {
        iter: alloc::collections::btree_map::IntoIter<String, TestVal>,
        pending: Option<TestVal>,
    }

    impl<'de> MapAccess<'de> for ValMapDe {
        type Error = TestSerdeErr;

        fn next_key_seed<K: de::DeserializeSeed<'de>>(
            &mut self,
            seed: K,
        ) -> Result<Option<K::Value>, Self::Error> {
            match self.iter.next() {
                Some((k, v)) => {
                    self.pending = Some(v);
                    seed.deserialize(k.into_deserializer()).map(Some)
                }
                None => Ok(None),
            }
        }

        fn next_value_seed<V: de::DeserializeSeed<'de>>(
            &mut self,
            seed: V,
        ) -> Result<V::Value, Self::Error> {
            let val = self
                .pending
                .take()
                .ok_or_else(|| TestSerdeErr(String::from("missing map value")))?;
            seed.deserialize(val)
        }
    }

    impl<'de> de::Deserializer<'de> for TestVal {
        type Error = TestSerdeErr;

        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
            match self {
                Self::Null => visitor.visit_unit(),
                Self::Bool(b) => visitor.visit_bool(b),
                Self::U64(n) => visitor.visit_u64(n),
                Self::I64(n) => visitor.visit_i64(n),
                Self::Str(s) => visitor.visit_string(s),
                Self::Seq(items) => visitor.visit_seq(ValSeqDe(items.into_iter())),
                Self::Map(map) => visitor.visit_map(ValMapDe {
                    iter: map.into_iter(),
                    pending: None,
                }),
            }
        }

        fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
            match self {
                Self::Null => visitor.visit_none(),
                other => visitor.visit_some(other),
            }
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
            bytes byte_buf unit unit_struct newtype_struct seq tuple tuple_struct
            map struct enum identifier ignored_any
        }
    }

    fn serde_roundtrip<T>(value: &T) -> Result<T, TestSerdeErr>
    where
        T: Serialize + for<'de> Deserialize<'de>,
    {
        let encoded = value.serialize(ValSerializer)?;
        T::deserialize(encoded)
    }

    #[test]
    fn control_plane_dtos_serde_roundtrip_without_secret_fields() {
        let token = ApiTokenSummary {
            token_id: String::from("tok-01"),
            label: String::from("ci-bot"),
            owner: String::from("britton"),
            role: String::from("repo_writer"),
            allowed_repos: vec![String::from("onixresearch/kiln")],
            created_ms: 1_000,
            expires_ms: 50_000,
            revoked_at_ms: None,
        };
        assert_eq!(serde_roundtrip(&token), Ok(token.clone()));
        assert!(token.is_active_at(25_000));
        assert!(!token.is_active_at(50_000));
        assert!(token.matches("KILN"));

        let approval = PrApprovalSummary {
            approval_id: String::from("appr-42"),
            repository: String::from("onixresearch/kiln"),
            pull_request_number: 108,
            candidate_id: String::from("cand-abc"),
            revision: String::from("deadbeef"),
            author: String::from("external-contrib"),
            status: String::from("pending"),
            decided_by: None,
            reason: None,
        };
        assert_eq!(serde_roundtrip(&approval), Ok(approval.clone()));
        assert!(approval.is_pending());
        assert!(approval.matches("external"));

        let remediation = RemediationSummary {
            fingerprint: String::from("fp-999"),
            repository: String::from("onixresearch/kiln"),
            branch: String::from("main"),
            action_kind: String::from("escalate_operator"),
            reason: String::from("max attempts exhausted"),
            attempt_number: 3,
        };
        assert_eq!(serde_roundtrip(&remediation), Ok(remediation.clone()));
        assert!(remediation.is_escalated());
        assert!(remediation.matches("exhausted"));

        let workload = WorkloadIdentitySummary {
            issuer: String::from("https://kiln.internal:8095"),
            active_kid: String::from("kid-0123456789abcdef"),
            key_count: 2,
            allowed_audiences: vec![String::from("kiln-deploy"), String::from("nix-cache")],
        };
        assert_eq!(serde_roundtrip(&workload), Ok(workload.clone()));
        assert!(workload.is_ready());
        assert!(workload.allows_audience("nix-cache"));
        assert!(!workload.allows_audience("unknown-aud"));

        let projection = ControlPlaneProjection {
            tokens: vec![token],
            approvals: vec![approval],
            remediations: vec![remediation],
            workload_identity: Some(workload),
        };
        assert_eq!(serde_roundtrip(&projection), Ok(projection.clone()));
        assert_eq!(projection.active_token_count(10_000), 1);
        assert_eq!(projection.pending_approvals().len(), 1);
        assert_eq!(projection.filtered_remediations("main").len(), 1);
    }

    #[test]
    fn parses_control_plane_json_and_strips_secret_digests() {
        let tokens_raw = r#"{
            "tokens": [
                {
                    "token_id": "tok-1",
                    "label": "deploy",
                    "owner": "alice",
                    "role": "admin",
                    "allowed_repos": ["onixresearch/kiln"],
                    "digest_blake3": "should-never-appear",
                    "plaintext": "kiln_secret_never_stored",
                    "created_ms": 100,
                    "expires_ms": 200,
                    "revoked_at_ms": null
                },
                {
                    "token_id": "",
                    "label": "ignored-empty-id"
                }
            ]
        }"#;
        let tokens = parse_tokens_json(tokens_raw);
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens.first().map(|t| t.token_id.as_str()), Some("tok-1"));
        // Verify serialized map contains no digest/plaintext keys.
        let encoded = tokens.first().and_then(|t| t.serialize(ValSerializer).ok());
        assert!(matches!(encoded, Some(TestVal::Map(_))));
        if let Some(TestVal::Map(map)) = encoded {
            assert!(!map.contains_key("digest_blake3"));
            assert!(!map.contains_key("plaintext"));
        }

        let approvals_raw = r#"{
            "approvals": [
                {
                    "approval_id": "appr-1",
                    "repository": "onixresearch/kiln",
                    "pull_request_number": 7,
                    "candidate_id": "cand-1",
                    "revision": "rev-1",
                    "author": "bob",
                    "status": "approved",
                    "decided_by": "britton",
                    "reason": "reviewed diff"
                }
            ]
        }"#;
        let approvals = parse_approvals_json(approvals_raw);
        assert_eq!(approvals.len(), 1);
        assert_eq!(
            approvals.first().and_then(|a| a.decided_by.as_deref()),
            Some("britton")
        );

        let rem_raw = r#"{
            "decision": {
                "outcome": "enqueue_repair_work",
                "fingerprint": "fp-1",
                "repository": "onixresearch/kiln",
                "branch": "main",
                "attempt_number": 2,
                "prompt_summary": "fix broken derivation"
            }
        }"#;
        let rem = parse_remediation_decision_json(rem_raw, "fallback", "dev");
        assert_eq!(
            rem,
            Some(RemediationSummary {
                fingerprint: String::from("fp-1"),
                repository: String::from("onixresearch/kiln"),
                branch: String::from("main"),
                action_kind: String::from("enqueue_repair_work"),
                reason: String::from("fix broken derivation"),
                attempt_number: 2,
            })
        );

        let disc_raw = r#"{"issuer":"http://aspen3:8095","jwks_uri":"http://aspen3:8095/.well-known/jwks.json"}"#;
        let jwks_raw = r#"{"keys":[{"kty":"OKP","crv":"Ed25519","use":"sig","alg":"EdDSA","kid":"kid-a","x":"abc"}]}"#;
        let wid = parse_workload_identity_json(disc_raw, jwks_raw, vec![String::from("aws")]);
        assert_eq!(
            wid,
            Some(WorkloadIdentitySummary {
                issuer: String::from("http://aspen3:8095"),
                active_kid: String::from("kid-a"),
                key_count: 1,
                allowed_audiences: vec![String::from("aws")],
            })
        );
    }

    #[test]
    fn control_plane_parsers_fail_closed_on_malformed_or_empty_inputs() {
        assert!(parse_tokens_json("{bad").is_empty());
        assert!(parse_approvals_json(r#"{"approvals":[{}]}"#).is_empty());
        assert_eq!(
            parse_remediation_decision_json(r#"{"outcome":"unknown_variant"}"#, "r", "b"),
            None
        );
        // Empty JWKS or missing issuer fails closed.
        assert_eq!(
            parse_workload_identity_json(r#"{"issuer":""}"#, r#"{"keys":[{"kid":"k"}]}"#, vec![]),
            None
        );
        assert_eq!(
            parse_workload_identity_json(
                r#"{"issuer":"https://kiln.local"}"#,
                r#"{"keys":[]}"#,
                vec![]
            ),
            None
        );
        assert!(!WorkloadIdentitySummary::default().is_ready());
    }
}
