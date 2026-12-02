//! Exact read-only native Lattice evidence for one canonical implementation attempt.
//! This does not infer liveness, host health, or served-model/replica lineage from
//! a Fleet placement, OMP usage, a declared model route, or a dispatch intent.

use std::io::Read as _;

mod reader;
#[cfg(test)]
mod tests;

pub use self::reader::read_lattice;

pub const PROFILE_SCHEMA: &str = "kiln.native-runtime-evidence-profile.v1";
pub const EVIDENCE_SCHEMA: &str = "kiln.native-runtime-evidence.v1";
const MAX_PROFILE_BYTES: u64 = 4_096;
const MAX_REQUEST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TRANSPORT_PROFILE_BYTES: u64 = 4_096;

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeEvidenceProfile {
    pub schema: String,
    pub implementation_database: std::path::PathBuf,
    /// The campaign producer's retained bound inputs, not a caller-provided artifact path.
    pub bound_input_directory: std::path::PathBuf,
    /// The existing v2 worker transport profile owns the qualified Lattice binary and state.
    pub transport_profile: std::path::PathBuf,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeEvidence {
    pub schema: &'static str,
    pub work_identity: kiln_core::types::ContentId,
    pub attempt_identity: kiln_core::types::ContentId,
    pub fence: u64,
    pub request_identity: kiln_core::types::ContentId,
    pub profile: kiln_adapter_lattice::worker::inspect::NativeProfile,
    pub worker: Option<kiln_adapter_lattice::worker::inspect::NativeInstance>,
    pub model_requests: kiln_adapter_lattice::worker::inspect::ModelRequests,
    pub agent_lineage: kiln_adapter_lattice::worker::inspect::AgentLineage,
}

pub(super) fn bounded_file(path: &std::path::Path, bound: u64) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|_| "native runtime input unavailable")?;
    let metadata = file
        .metadata()
        .map_err(|_| "native runtime input unavailable")?;
    if !metadata.is_file()
        || metadata.len() > bound
        || std::fs::canonicalize(path).map_err(|_| "native runtime input unavailable")? != path
    {
        return Err("native runtime input is not a bounded canonical ordinary file".into());
    }
    let capacity = usize::try_from(metadata.len())
        .map_err(|_| "native runtime input exceeds address space")?;
    let mut bytes = Vec::with_capacity(capacity);
    file.take(bound + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "native runtime input unreadable")?;
    if bytes.len() as u64 > bound {
        return Err("native runtime input exceeds byte bound".into());
    }
    Ok(bytes)
}

impl RuntimeEvidenceProfile {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = bounded_file(path, MAX_PROFILE_BYTES)?;
        let profile: Self =
            serde_json::from_slice(&bytes).map_err(|_| "native runtime profile malformed")?;
        if profile.schema != PROFILE_SCHEMA
            || [
                &profile.implementation_database,
                &profile.bound_input_directory,
                &profile.transport_profile,
            ]
            .iter()
            .any(|candidate| !candidate.is_absolute())
        {
            return Err("native runtime profile identity or paths invalid".into());
        }
        let directory = std::fs::symlink_metadata(&profile.bound_input_directory)
            .map_err(|_| "campaign bound inputs unavailable")?;
        if !directory.is_dir()
            || std::fs::canonicalize(&profile.bound_input_directory)
                .map_err(|_| "campaign bound inputs unavailable")?
                != profile.bound_input_directory
        {
            return Err("campaign bound inputs must be a canonical directory".into());
        }
        let transport: kiln_adapter_lattice::worker::WorkerTransportProfile =
            serde_json::from_slice(&bounded_file(
                &profile.transport_profile,
                MAX_TRANSPORT_PROFILE_BYTES,
            )?)
            .map_err(|_| "native transport profile malformed")?;
        if transport.schema != "kiln.lattice-implementation-cli.v2"
            || !transport.state_directory.is_absolute()
            || !transport.output_directory.is_absolute()
            || !transport.lattice_program.is_absolute()
        {
            return Err("native transport profile is not the approved v2 producer".into());
        }
        Ok(profile)
    }
}
