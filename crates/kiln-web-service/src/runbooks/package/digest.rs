//! Manifest schema validation, declared file pin checking, and BLAKE3 identity hashing.

const MAX_RELATIVE_PATH_BYTES: usize = 256;
const BUNDLE_IDENTITY_DOMAIN: &[u8] = b"lattice.workflow-template-bundle.v1";
const MANIFEST_SCHEMA_V1: u64 = 1;
const MANIFEST_SCHEMA_V2: u64 = 2;

#[derive(Debug, serde::Deserialize)]
pub(super) struct ManifestRecord {
    schema_version: u64,
    id: String,
    #[serde(default = "default_none")]
    mode: Option<String>,
    workflow: FilePin,
    #[serde(default = "default_none")]
    orchestration: Option<FilePin>,
    #[serde(default = "Vec::new")]
    assets: Vec<AssetPin>,
}

#[derive(Debug, serde::Deserialize)]
struct FilePin {
    path: String,
    blake3: String,
}

#[derive(Debug, serde::Deserialize)]
struct AssetPin {
    path: String,
    media_kind: String,
    blake3: String,
    #[serde(rename = "required")]
    is_required: bool,
}

fn default_none<T>() -> Option<T> {
    None
}

pub(super) fn parse_manifest<'a>(
    captured: &'a std::collections::BTreeMap<String, Vec<u8>>,
    bundle_id: &str,
) -> Result<(&'a [u8], ManifestRecord), super::BundleVerifyError> {
    let manifest_bytes = captured
        .get(super::MANIFEST_FILE_NAME)
        .ok_or_else(|| super::BundleVerifyError::Drift("bundle manifest.ncl is missing".into()))?;
    let manifest_text = std::str::from_utf8(manifest_bytes)
        .map_err(|_| super::BundleVerifyError::Drift("bundle manifest.ncl is not UTF-8".into()))?;
    let parsed_value = super::grammar::parse_nickel_literal(manifest_text).map_err(|msg| {
        super::BundleVerifyError::Drift(format!("bundle manifest invalid: {msg}"))
    })?;
    let manifest: ManifestRecord = serde_json::from_value(parsed_value)
        .map_err(|_| super::BundleVerifyError::Drift("bundle manifest schema mismatch".into()))?;

    if !matches!(
        manifest.schema_version,
        MANIFEST_SCHEMA_V1 | MANIFEST_SCHEMA_V2
    ) || manifest.id != bundle_id
    {
        return Err(super::BundleVerifyError::Drift(
            "bundle manifest schema_version or id mismatch".into(),
        ));
    }
    if manifest.schema_version == MANIFEST_SCHEMA_V2
        && !matches!(manifest.mode.as_deref(), Some("read_only" | "mutating"))
    {
        return Err(super::BundleVerifyError::Drift(
            "bundle manifest schema 2 missing valid mode".into(),
        ));
    }
    Ok((manifest_bytes.as_slice(), manifest))
}

pub(super) fn collect_declared_pins(
    manifest: &ManifestRecord,
) -> Result<std::collections::BTreeMap<String, (String, bool)>, super::BundleVerifyError> {
    let mut declared = std::collections::BTreeMap::new();
    insert_pin(&mut declared, &manifest.workflow, true)?;
    if let Some(orch) = &manifest.orchestration {
        insert_pin(&mut declared, orch, true)?;
    }
    if manifest.assets.len() > super::MAX_BUNDLE_FILES {
        return Err(super::BundleVerifyError::Drift(
            "bundle exceeds MAX_BUNDLE_FILES".into(),
        ));
    }
    for asset in &manifest.assets {
        if asset.media_kind.is_empty()
            || !asset.media_kind.replace('/', "-").bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'.' | b'_' | b'-')
            })
        {
            return Err(super::BundleVerifyError::Drift(
                "bundle asset media_kind invalid".into(),
            ));
        }
        insert_pin(
            &mut declared,
            &FilePin {
                path: asset.path.clone(),
                blake3: asset.blake3.clone(),
            },
            asset.is_required,
        )?;
    }
    Ok(declared)
}

pub(super) fn verify_captured_files(
    captured: &std::collections::BTreeMap<String, Vec<u8>>,
    declared: &std::collections::BTreeMap<String, (String, bool)>,
) -> Result<std::collections::BTreeMap<String, String>, super::BundleVerifyError> {
    let mut file_identities = std::collections::BTreeMap::new();
    for (rel_path, bytes) in captured {
        if rel_path == super::MANIFEST_FILE_NAME {
            continue;
        }
        let Some((expected_hex, _is_required)) = declared.get(rel_path) else {
            return Err(super::BundleVerifyError::Drift(format!(
                "bundle contains undeclared file {rel_path}"
            )));
        };
        let actual_hex = blake3::hash(bytes).to_hex().to_string();
        if &actual_hex != expected_hex {
            return Err(super::BundleVerifyError::Drift(format!(
                "bundle file {rel_path} BLAKE3 digest mismatch"
            )));
        }
        if file_identities.len() >= super::MAX_BUNDLE_FILES {
            return Err(super::BundleVerifyError::Drift(
                "bundle file count exceeded".into(),
            ));
        }
        file_identities.insert(rel_path.clone(), actual_hex);
    }
    for (rel_path, (_hex, is_required)) in declared {
        if *is_required && !file_identities.contains_key(rel_path) {
            return Err(super::BundleVerifyError::Drift(format!(
                "bundle missing declared file {rel_path}"
            )));
        }
    }
    Ok(file_identities)
}

pub(super) fn compute_bundle_identity(
    manifest_identity: &str,
    file_identities: &std::collections::BTreeMap<String, String>,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(BUNDLE_IDENTITY_DOMAIN);
    hasher.update(manifest_identity.as_bytes());
    for (path, digest) in file_identities {
        hasher.update(path.as_bytes());
        hasher.update(digest.as_bytes());
    }
    blake3::hash(hasher.finalize().as_bytes())
        .to_hex()
        .to_string()
}

fn insert_pin(
    declared: &mut std::collections::BTreeMap<String, (String, bool)>,
    pin: &FilePin,
    is_required: bool,
) -> Result<(), super::BundleVerifyError> {
    if !safe_relative_path(&pin.path) || pin.path == super::MANIFEST_FILE_NAME {
        return Err(super::BundleVerifyError::Drift(format!(
            "bundle path unsafe: {}",
            pin.path
        )));
    }
    if !super::super::policy::syntax::is_hex64(&pin.blake3) {
        return Err(super::BundleVerifyError::Drift(format!(
            "bundle file pin blake3 invalid for {}",
            pin.path
        )));
    }
    if declared
        .insert(pin.path.clone(), (pin.blake3.clone(), is_required))
        .is_some()
    {
        return Err(super::BundleVerifyError::Drift(format!(
            "bundle path duplicated: {}",
            pin.path
        )));
    }
    Ok(())
}

fn safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_RELATIVE_PATH_BYTES
        && path.is_ascii()
        && !path.starts_with('/')
        && !path.ends_with('/')
        && !path.contains("//")
        && !path.contains('\\')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
}
