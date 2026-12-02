//! Parser for `/v1/claims` and `/api/fleet/claims` JSON payloads.

use alloc::string::ToString;

pub(super) fn parse_claims_from_value(
    value: &crate::doc::JsonValue,
) -> alloc::vec::Vec<super::ClaimSnapshot> {
    let Some(rows) = value
        .get("claims")
        .and_then(crate::doc::JsonValue::as_array)
    else {
        return alloc::vec::Vec::new();
    };
    rows.iter()
        .filter(|c| c.as_object().is_some())
        .map(|c| {
            let identity = c
                .get("identity")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let scope = c
                .pointer("/scope/target/repository")
                .or_else(|| c.pointer("/scope/target/machine"))
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("scope")
                .to_string();
            let tool = c
                .pointer("/holder/tool")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("agent");
            let host = c
                .pointer("/holder/host")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("host");
            let fence = c
                .get("fence")
                .and_then(crate::doc::JsonValue::as_u64)
                .unwrap_or(0);
            let purpose = c
                .get("purpose")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let expires_ms = c.get("expires_ms").and_then(crate::doc::JsonValue::as_u64);
            let state = match c.get("state") {
                Some(crate::doc::JsonValue::Str(s)) => Some(s.clone()),
                Some(crate::doc::JsonValue::Object(map)) => map.keys().next().cloned(),
                Some(
                    crate::doc::JsonValue::Null
                    | crate::doc::JsonValue::Bool(_)
                    | crate::doc::JsonValue::U64(_)
                    | crate::doc::JsonValue::OtherNumber
                    | crate::doc::JsonValue::Array(_),
                )
                | None => None,
            };
            super::ClaimSnapshot {
                identity,
                scope,
                holder: alloc::format!("{tool}@{host}"),
                fence,
                purpose,
                expires_ms,
                state,
            }
        })
        .collect()
}

/// Parse `/v1/claims` or `/api/fleet/claims` JSON into typed [`super::ClaimSnapshot`]s.
#[must_use]
pub fn parse_claims_json(raw: &str) -> alloc::vec::Vec<super::ClaimSnapshot> {
    let Ok(value) = crate::doc::parse_json(raw) else {
        return alloc::vec::Vec::new();
    };
    parse_claims_from_value(&value)
}
