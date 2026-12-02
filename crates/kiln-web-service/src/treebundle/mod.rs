use base64::Engine as _;

mod collect;
mod synth;

pub use self::collect::{CaptureRequest, capture};
pub use self::synth::{SyntheticRepository, reconstruct};

pub const MAX_SNAPSHOT_BYTES: usize = 524_288;
pub const MAX_SNAPSHOT_FILES: usize = 256;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SnapshotFile {
    pub path: String,
    pub executable: bool,
    pub body_base64: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SnapshotManifest {
    pub schema: String,
    pub project_id: String,
    pub reference: String,
    pub base_revision: String,
    pub files: Vec<SnapshotFile>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotProvenance {
    pub manifest_id: String,
    pub base_revision: String,
    pub synthetic_revision: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotRecord {
    pub manifest: SnapshotManifest,
    pub provenance: SnapshotProvenance,
}

pub fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.contains(['\\', '\0'])
        && !path.bytes().any(|b| b.is_ascii_control())
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.eq_ignore_ascii_case(".git"))
}

pub fn hex(value: &str, bytes: impl core::convert::TryInto<u64>) -> bool {
    let Ok(bytes) = bytes.try_into() else {
        return false;
    };
    let Ok(bytes) = usize::try_from(bytes) else {
        return false;
    };
    value.len() == bytes.saturating_mul(2)
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl SnapshotManifest {
    pub fn admit(&self) -> Result<(), String> {
        if self.schema != "kiln.dirty-snapshot.v1"
            || !crate::profile::identifier(&self.project_id)
            || !hex(&self.base_revision, 20)
            || !self.reference.starts_with("refs/")
            || self.reference.len() > 1024
            || self.files.is_empty()
            || self.files.len() > MAX_SNAPSHOT_FILES
        {
            return Err("snapshot_manifest_invalid".into());
        }
        let mut prior: Option<&str> = None;
        let mut total = 0usize;
        for file in &self.files {
            if !safe_path(&file.path) || prior.is_some_and(|p| p >= file.path.as_str()) {
                return Err("snapshot_path_invalid".into());
            }
            prior = Some(&file.path);
            if let Some(body) = &file.body_base64 {
                if body.len() > MAX_SNAPSHOT_BYTES.saturating_mul(4).div_ceil(3) {
                    return Err("snapshot_byte_bound".into());
                }
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(body)
                    .map_err(|_| "snapshot_encoding_invalid")?;
                total = total
                    .checked_add(bytes.len())
                    .ok_or("snapshot_byte_bound")?;
                if total > MAX_SNAPSHOT_BYTES {
                    return Err("snapshot_byte_bound".into());
                }
            } else if file.executable {
                return Err("snapshot_delete_invalid".into());
            }
        }
        Ok(())
    }

    pub fn identity(&self) -> Result<String, String> {
        self.admit()?;
        let bytes = serde_json::to_vec(self).map_err(|_| "snapshot_encoding_invalid")?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }
}
