//! Operator-pinned recovery of an original Lattice dispatch, never a replacement.
//!
//! The browser supplies only the attempt/fence and the reviewed request digest.
//! Request bytes, transport, owner authority and database are loaded once from
//! the protected startup profile; no URL or POST field selects a route.

use std::io::Read as _;

mod admit;
mod observe;
mod replay;
#[cfg(test)]
mod tests;
mod view;

pub use self::observe::{ResponseRequest, handle};

pub const ROUTE: &str = "/api/implementation/dispatch-recovery";
const SCHEMA: &str = "kiln.dispatch-recovery-observation.v1";
const RESULT_SCHEMA: &str = "kiln.dispatch-recovery-result.v1";
const PROFILE_SCHEMA: &str = "kiln.dispatch-recovery-profile.v1";
const MAX_RESPONSE_BYTES: usize = 16 * 1024;
const MAX_PROFILE_BYTES: u64 = 1024 * 1024;
const MAX_REQUEST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_POST_BYTES: usize = 256;
const NON_CLAIMS: [&str; 3] = [
    "recovery only queries the original Lattice request and never dispatches a replacement",
    "a persisted transport intent is not proof of execution, termination or eligibility to retry",
    "a transport acknowledgement is not proof of workflow termination or candidate completion",
];

/// A closed operator profile. Paths and credentials never come from an HTTP request.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecoveryProfile {
    pub(super) schema: String,
    pub(super) principal: String,
    pub(super) local_operator: String,
    pub(super) database: std::path::PathBuf,
    pub(super) enrollment: kiln_core::implementation::Enrollment,
    pub(super) request: std::path::PathBuf,
    pub(super) profile: lattice_workflow_contract::CapabilityProfile,
    pub(super) transport_profile: lattice_workflow_transport::TransportProfile,
    pub(super) socket_path: std::path::PathBuf,
    pub(super) maximum_records: usize,
}

/// Startup-validated, operator-retained exact request and route.
#[derive(Debug)]
pub struct RecoveryConfig {
    pub(super) profile: RecoveryProfile,
    pub(super) request: lattice_workflow_contract::WorkflowRequest,
    pub(super) request_bytes: Vec<u8>,
    pub(super) request_digest: kiln_core::types::ContentId,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecoveryCommand {
    pub(super) request_digest: kiln_core::types::ContentId,
}

impl RecoveryConfig {
    /// Load the protected profile and snapshot the exact request bytes at startup.
    /// The digest must match the durable seal at the point of each recovery.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        if !absolute(path) {
            return Err("recovery profile path must be absolute".into());
        }
        let bytes = read_bounded(path, MAX_PROFILE_BYTES)?;
        let profile: RecoveryProfile =
            serde_json::from_slice(&bytes).map_err(|_| "recovery profile is malformed")?;
        validate_profile(&profile)?;
        let request_bytes = read_bounded(&profile.request, MAX_REQUEST_BYTES)?;
        if request_bytes.is_empty() {
            return Err("recovery request is empty".into());
        }
        let request =
            serde_json::from_slice(&request_bytes).map_err(|_| "recovery request is malformed")?;
        let request_digest = kiln_core::types::ContentId::from_blake3_hex(
            blake3::hash(&request_bytes).to_hex().to_string(),
        )
        .map_err(|_| "recovery request digest is invalid")?;
        Ok(Self {
            profile,
            request,
            request_bytes,
            request_digest,
        })
    }
}

fn validate_profile(profile: &RecoveryProfile) -> Result<(), String> {
    if profile.schema != PROFILE_SCHEMA
        || profile.principal.is_empty()
        || profile.principal.len() > 128
        || profile.local_operator.is_empty()
        || !absolute(&profile.database)
        || !absolute(&profile.request)
        || !absolute(&profile.socket_path)
    {
        return Err("recovery profile scope is invalid".into());
    }
    if profile.transport_profile.limits.maximum_frame_bytes < 4 * 1024 * 1024 {
        return Err("recovery transport cannot carry the adapter response bound".into());
    }
    kiln_core::implementation::authority::LocalOperatorAuthority::new(
        profile.local_operator.clone(),
        false,
    )
    .map_err(|_| "recovery local operator is invalid")?;
    kiln_adapter_lattice::UnixWorkflowExchange::new(
        profile.socket_path.clone(),
        profile.transport_profile.clone(),
        profile.profile.clone(),
        profile.maximum_records,
    )
    .map_err(|_| "recovery transport profile is invalid")?;
    Ok(())
}

pub(super) fn absolute(path: &std::path::Path) -> bool {
    path.is_absolute()
        && path.components().all(|part| {
            matches!(
                part,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            )
        })
}

pub(super) fn read_bounded(path: &std::path::Path, limit: u64) -> Result<Vec<u8>, String> {
    let mut file = std::fs::File::open(path).map_err(|_| "recovery input unavailable")?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "recovery input unavailable")?;
    let read_len = u64::try_from(bytes.len()).map_err(|_| "recovery input exceeds byte bound")?;
    if read_len > limit {
        return Err("recovery input exceeds byte bound".into());
    }
    Ok(bytes)
}

pub(super) fn error(status: u16, code: &'static str) -> crate::engine::ApiResponse {
    crate::engine::ApiResponse {
        status,
        content_type: "application/json",
        body: serde_json::json!({"code": code, "message": "Request could not be admitted"})
            .to_string()
            .into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
}

pub(super) fn json_response(status: u16, value: serde_json::Value) -> crate::engine::ApiResponse {
    crate::engine::ApiResponse {
        status,
        content_type: "application/json",
        body: value.to_string().into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
}
