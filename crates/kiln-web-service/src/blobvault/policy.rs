//! Pure admission, path validation, content verification, and profile preflight.

use base64::Engine as _;

const MAX_PROJECTS: usize = 256;
const MAX_POLICY_LIST_ITEMS: usize = 256;

pub fn hex(value: &str) -> bool {
    kiln_types::is_hex64(value)
}

/// Cache data is never a credential transport. Deny sensitive components even
/// when an operator accidentally declares a broad output directory.
pub fn safe_path(path: &std::path::Path) -> bool {
    !path.as_os_str().is_empty()
        && path.as_os_str().len() <= 1024
        && path.components().all(|part| {
            let std::path::Component::Normal(name) = part else {
                return false;
            };
            let Some(name) = name.to_str() else {
                return false;
            };
            let lower = name.to_ascii_lowercase();
            !name.is_empty()
                && name.bytes().all(|b| (33..=126).contains(&b) && b != b'\\')
                && !matches!(
                    lower.as_str(),
                    ".git"
                        | ".ssh"
                        | ".aws"
                        | ".azure"
                        | ".config"
                        | ".gnupg"
                        | ".netrc"
                        | ".npmrc"
                        | ".pypirc"
                        | "credentials"
                        | "id_rsa"
                        | "id_ed25519"
                )
                && !lower.starts_with(".env")
                && !lower.contains("credential")
                && !lower.contains("secret")
                && !lower.contains("token")
                && !lower.ends_with(".pem")
                && !lower.ends_with(".key")
        })
}

fn valid_paths(paths: &[std::path::PathBuf]) -> bool {
    !paths.is_empty()
        && paths.len() <= super::MAX_FILES
        && paths.iter().all(|p| safe_path(p))
        && paths.iter().enumerate().all(|(i, p)| {
            paths
                .iter()
                .skip(i.saturating_add(1))
                .all(|q| !p.starts_with(q) && !q.starts_with(p))
        })
}

impl super::WorkerCacheProfile {
    pub fn admit(&self) -> Result<(), String> {
        if !kiln_types::bounded_printable_ascii(&self.producer, 256usize)
            || !kiln_types::bounded_printable_ascii(&self.toolchain, 256usize)
            || !kiln_types::bounded_printable_ascii(&self.platform, 256usize)
            || !valid_paths(&self.inputs)
            || !valid_paths(&self.paths)
            || self.maximum_entry_bytes == 0
            || self.maximum_entry_bytes > super::MAX_ENTRY_BYTES
            || self.maximum_files == 0
            || self.maximum_files > super::MAX_FILES
        {
            return Err("worker cache policy rejected".into());
        }
        Ok(())
    }
}

impl super::CacheKey {
    pub fn admit(&self) -> Result<(), String> {
        if !crate::profile::identifier(&self.project_id)
            || !crate::profile::identifier(&self.node_id)
            || !kiln_types::bounded_printable_ascii(&self.producer, 256usize)
            || !kiln_types::bounded_printable_ascii(&self.toolchain, 256usize)
            || !kiln_types::bounded_printable_ascii(&self.platform, 256usize)
            || !valid_paths(&self.paths)
            || self.inputs.is_empty()
            || self.inputs.len() > super::MAX_FILES
            || self.inputs.iter().any(|(p, h)| !safe_path(p) || !hex(h))
        {
            return Err("cache key rejected".into());
        }
        Ok(())
    }

    pub fn identity(&self) -> Result<String, String> {
        self.admit()?;
        crate::engine::api::blake3_json_hex(
            &("kiln.shared-cache.key.v1", self),
            "cache key encoding failed",
        )
    }
}

impl super::CacheEntry {
    pub fn verify(
        &self,
        maximum: impl core::convert::TryInto<u64>,
        maximum_files: impl core::convert::TryInto<u64>,
    ) -> Result<u64, String> {
        let maximum = maximum
            .try_into()
            .map_err(|_| "cache maximum byte bound rejected")?;
        let maximum_files = maximum_files
            .try_into()
            .map_err(|_| "cache maximum file bound rejected")?;
        self.key.admit()?;
        let file_count =
            u64::try_from(self.files.len()).map_err(|_| "cache file count overflow")?;
        if file_count > maximum_files || self.files.len() > super::MAX_FILES {
            return Err("cache file count exceeded".into());
        }
        let max_encoded = (maximum.saturating_add(2) / 3).saturating_mul(4);
        let mut seen = std::collections::BTreeSet::new();
        let mut total = 0_u64;
        for file in &self.files {
            let encoded_len =
                u64::try_from(file.body_base64.len()).map_err(|_| "cache byte overflow")?;
            if seen.len() >= super::MAX_FILES
                || !safe_path(&file.path)
                || !hex(&file.blake3)
                || !seen.insert(file.path.as_path())
                || !self
                    .key
                    .paths
                    .iter()
                    .any(|root| file.path.starts_with(root))
                || encoded_len > max_encoded
            {
                return Err("cache manifest path or size rejected".into());
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&file.body_base64)
                .map_err(|_| "cache file encoding rejected")?;
            let decoded_len = u64::try_from(bytes.len()).map_err(|_| "cache byte overflow")?;
            total = total
                .checked_add(decoded_len)
                .ok_or("cache byte overflow")?;
            if total > maximum || blake3::hash(&bytes).to_hex().as_str() != file.blake3 {
                return Err("cache content integrity rejected".into());
            }
        }
        for path in &seen {
            if path
                .ancestors()
                .skip(1)
                .any(|ancestor| seen.contains(ancestor))
            {
                return Err("cache file directory conflict".into());
            }
        }
        Ok(total)
    }
}

impl super::CacheEnvelope {
    pub fn new(entry: super::CacheEntry) -> Result<Self, String> {
        let blake3 =
            blake3::hash(&serde_json::to_vec(&entry).map_err(|_| "cache encoding failed")?)
                .to_hex()
                .to_string();
        Ok(Self { entry, blake3 })
    }

    pub fn verify(
        &self,
        maximum: impl core::convert::TryInto<u64>,
        maximum_files: impl core::convert::TryInto<u64>,
    ) -> Result<u64, String> {
        let total = self.entry.verify(maximum, maximum_files)?;
        let digest =
            blake3::hash(&serde_json::to_vec(&self.entry).map_err(|_| "cache encoding failed")?);
        if !hex(&self.blake3) || digest.to_hex().as_str() != self.blake3 {
            return Err("cache envelope integrity rejected".into());
        }
        Ok(total)
    }
}

impl super::CacheProfile {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = crate::worker::files::regular(path, super::MAX_POLICY_BYTES, false)?;
        let profile: Self = serde_json::from_slice(&bytes).map_err(|_| "cache policy malformed")?;
        profile.preflight()?;
        Ok(profile)
    }

    /// Validate deployment prerequisites without creating or pruning anything.
    pub fn preflight(&self) -> Result<(), String> {
        self.admit()?;
        crate::worker::files::owned_directory(&self.directory)
    }

    pub fn preflight_for(&self, service: &crate::profile::ServiceProfile) -> Result<(), String> {
        self.preflight()?;
        if self.maximum_wire_bytes() > service.bounds.max_request_bytes
            || self.maximum_wire_bytes() > service.bounds.max_response_bytes
        {
            return Err("cache envelope bound exceeds service HTTP transport policy".into());
        }
        if self.directory.starts_with(&service.state_directory)
            || service.state_directory.starts_with(&self.directory)
            || service.projects.iter().any(|p| {
                self.directory.starts_with(&p.repository_path)
                    || p.repository_path.starts_with(&self.directory)
            })
            || self.projects.iter().any(|p| {
                !service
                    .projects
                    .iter()
                    .any(|configured| configured.id == p.project_id)
            })
        {
            return Err("cache storage or project scope overlaps canonical state".into());
        }
        Ok(())
    }

    pub fn admit(&self) -> Result<(), String> {
        let max_entry_u64 =
            u64::try_from(self.maximum_entry_bytes).map_err(|_| "cache policy rejected")?;
        if self.schema != "kiln.web-cache.v1"
            || !crate::cfgmodel::absolute(&self.directory)
            || self.maximum_entry_bytes == 0
            || self.maximum_entry_bytes > super::MAX_ENTRY_BYTES
            || self.maximum_total_bytes < max_entry_u64
            || self.maximum_entries == 0
            || self.maximum_entries > super::MAX_ENTRIES
            || self.maximum_age_seconds == 0
            || self.maximum_age_seconds > super::MAX_AGE_SECONDS
            || self.maximum_files == 0
            || self.maximum_files > super::MAX_FILES
            || self.projects.is_empty()
            || self.projects.len() > MAX_PROJECTS
        {
            return Err("cache policy rejected".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for project in &self.projects {
            if seen.len() >= MAX_PROJECTS
                || !crate::profile::identifier(&project.project_id)
                || !seen.insert(&project.project_id)
                || !valid_paths(&project.paths)
                || [&project.producers, &project.toolchains, &project.platforms]
                    .iter()
                    .any(|list| {
                        list.is_empty()
                            || list.len() > MAX_POLICY_LIST_ITEMS
                            || list
                                .iter()
                                .any(|v| !kiln_types::bounded_printable_ascii(v, 256usize))
                    })
            {
                return Err("cache project policy rejected".into());
            }
        }
        Ok(())
    }

    pub fn admits_key(&self, key: &super::CacheKey) -> bool {
        key.admit().is_ok()
            && self.projects.iter().any(|p| {
                p.project_id == key.project_id
                    && p.producers.contains(&key.producer)
                    && p.toolchains.contains(&key.toolchain)
                    && p.platforms.contains(&key.platform)
                    && key
                        .paths
                        .iter()
                        .all(|path| p.paths.iter().any(|allowed| path.starts_with(allowed)))
            })
    }

    pub(crate) fn maximum_wire_bytes(&self) -> usize {
        // JSON/base64 expansion plus bounded per-file paths and hashes.
        self.maximum_entry_bytes
            .saturating_mul(2)
            .saturating_add(self.maximum_files.saturating_mul(2048))
            .saturating_add(super::MAX_POLICY_BYTES)
    }
}
