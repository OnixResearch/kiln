pub(super) const KID_HEX_LEN: usize = 16;
const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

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

pub(super) fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        let hi = usize::from(byte >> 4);
        let lo = usize::from(byte & 0x0f);
        if let (Some(&hi_ch), Some(&lo_ch)) = (HEX_DIGITS.get(hi), HEX_DIGITS.get(lo)) {
            out.push(char::from(hi_ch));
            out.push(char::from(lo_ch));
        }
    }
    out
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte.saturating_sub(b'0')),
        b'a'..=b'f' => Some(byte.saturating_sub(b'a').saturating_add(10)),
        b'A'..=b'F' => Some(byte.saturating_sub(b'A').saturating_add(10)),
        _ => None,
    }
}

pub(super) fn decode_hex_32(hex: &str, field: &str) -> Result<[u8; 32], String> {
    if hex.len() != 64 {
        return Err(format!(
            "workload_identity_key_file: {field} must be 64 hex characters (32 bytes)"
        ));
    }
    let mut out = [0u8; 32];
    for (dst, chunk) in out.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        let Some(hi) = chunk.first().copied().and_then(decode_hex_nibble) else {
            return Err(format!(
                "workload_identity_key_file: {field} contains invalid hex"
            ));
        };
        let Some(lo) = chunk.get(1).copied().and_then(decode_hex_nibble) else {
            return Err(format!(
                "workload_identity_key_file: {field} contains invalid hex"
            ));
        };
        *dst = (hi << 4) | lo;
    }
    Ok(out)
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
