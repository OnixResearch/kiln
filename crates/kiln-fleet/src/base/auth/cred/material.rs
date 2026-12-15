pub(super) const KID_HEX_LEN: usize = 16;

fn default_key_schema() -> String {
    super::WORKLOAD_KEY_SCHEMA.to_owned()
}

pub(super) fn format_diagnostic(diagnostic: kiln_types::Diagnostic) -> String {
    format!("{}: {}", diagnostic.code, diagnostic.message)
}

pub(super) fn compute_kid(public_key_bytes: &[u8; 32]) -> String {
    blake3::hash(public_key_bytes)
        .to_hex()
        .as_str()
        .chars()
        .take(KID_HEX_LEN)
        .collect()
}

pub(super) use kiln_types::encode_lowercase_hex as encode_hex;

pub(super) fn decode_hex_32(hex: &str, field: &str) -> Result<[u8; 32], String> {
    if hex.len() != kiln_types::BLAKE3_HEX_BYTES {
        return Err(format!(
            "workload_identity_key_file: {field} must be 64 hex characters (32 bytes)"
        ));
    }
    kiln_types::decode_hex_32(hex)
        .ok_or_else(|| format!("workload_identity_key_file: {field} contains invalid hex"))
}

pub(super) fn generate_signing_key() -> Result<(ed25519_dalek::SigningKey, String), String> {
    let mut seed = [0u8; 32];
    crate::runtime::fill_random(&mut seed)
        .map_err(|error| format!("workload_identity_entropy: getrandom failed: {error}"))?;
    let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
    let kid = compute_kid(signing_key.verifying_key().as_bytes());
    Ok((signing_key, kid))
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PreviousVerificationKey {
    pub(super) kid: String,
    pub(super) public_key_bytes: [u8; 32],
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PersistedWorkloadKeys {
    #[serde(default = "default_key_schema")]
    pub(super) schema: String,
    pub(super) active_seed_hex: String,
    #[serde(default = "crate::runtime::default_empty_vec")]
    pub(super) previous_public_keys_hex: Vec<String>,
}

pub(super) fn persist_keys(
    path: &std::path::Path,
    signing_key: &ed25519_dalek::SigningKey,
    previous_keys: &[PreviousVerificationKey],
) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "workload_identity_key_persist: cannot create directory {}: {error}",
                parent.display()
            )
        })?;
    }
    let document = PersistedWorkloadKeys {
        schema: super::WORKLOAD_KEY_SCHEMA.to_owned(),
        active_seed_hex: encode_hex(&signing_key.to_bytes()),
        previous_public_keys_hex: previous_keys
            .iter()
            .map(|entry| encode_hex(&entry.public_key_bytes))
            .collect(),
    };
    let encoded = serde_json::to_vec_pretty(&document)
        .map_err(|error| format!("workload_identity_key_persist: cannot encode keys: {error}"))?;
    super::storage::publish_key_bytes(path, &encoded)
}
