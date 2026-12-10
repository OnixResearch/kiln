//! Shared argument types, flag parsing, and input validators.

const HEX_IDENTITY_LEN: usize = 64;
const MAX_PATH_ID_LEN: usize = 128;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Usage(pub(super) String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RunOptions {
    pub(super) config: std::path::PathBuf,
    pub(super) console_url: Option<String>,
    pub(super) secrets_kek_file: Option<std::path::PathBuf>,
    pub(super) is_legacy_sync: bool,
    pub(super) is_unified: bool,
    pub(super) is_wal_allowed: bool,
    /// `--cluster-*` flags; only valid with `--unified`.
    pub(super) cluster: Option<ClusterFlags>,
}

/// Raw `run --unified` cluster flags. The shared secret is read from
/// `key_file` at start-up and never appears on argv.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ClusterFlags {
    pub(super) node_id: String,
    pub(super) listen: String,
    pub(super) peers: Vec<String>,
    pub(super) peer_apis: Vec<String>,
    pub(super) key_file: std::path::PathBuf,
    pub(super) state_dir: Option<std::path::PathBuf>,
    pub(super) is_bootstrap: bool,
    pub(super) tick_ms: Option<u64>,
    pub(super) preferred_leader: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CheckConfigOptions {
    pub(super) config: std::path::PathBuf,
    pub(super) inventory: Option<std::path::PathBuf>,
    pub(super) enrollment: Option<std::path::PathBuf>,
    pub(super) should_skip_path_existence: bool,
}

#[derive(Debug, PartialEq)]
pub(super) struct ParsedRequest {
    pub(super) server: Option<String>,
    pub(super) method: &'static str,
    pub(super) path: String,
    pub(super) body: Option<serde_json::Value>,
}

pub(super) type Flags = std::collections::BTreeMap<String, String>;

pub(super) fn flags(
    arguments: &[String],
    required_flags: &[&str],
    optional: &[&str],
) -> Result<Flags, Usage> {
    let mut parsed = Flags::new();
    let mut iterator = arguments.iter();
    while let Some(name) = iterator.next() {
        if !required_flags.contains(&name.as_str()) && !optional.contains(&name.as_str()) {
            return Err(Usage(format!("unknown argument {name}")));
        }
        let value = iterator
            .next()
            .ok_or_else(|| Usage(format!("{name} needs a value")))?;
        if parsed.insert(name.clone(), value.clone()).is_some() {
            return Err(Usage(format!("{name} is repeated")));
        }
    }
    for name in required_flags {
        if !parsed.contains_key(*name) {
            return Err(Usage(format!("{name} is required")));
        }
    }
    Ok(parsed)
}

pub(super) fn insert_unique_flag(
    parsed: &mut Flags,
    name: &str,
    iterator: &mut std::slice::Iter<'_, String>,
) -> Result<(), Usage> {
    let value = iterator
        .next()
        .ok_or_else(|| Usage(format!("{name} needs a value")))?;
    if parsed.insert(name.to_owned(), value.clone()).is_some() {
        return Err(Usage(format!("{name} is repeated")));
    }
    Ok(())
}

pub(super) fn required(flags: &Flags, name: &str) -> Result<String, Usage> {
    flags
        .get(name)
        .cloned()
        .ok_or_else(|| Usage(format!("{name} is required")))
}

pub(super) fn number(flags: &Flags, name: &str) -> Result<u64, Usage> {
    required(flags, name)?
        .parse::<u64>()
        .map_err(|_| Usage(format!("{name} must be a non-negative integer")))
}

pub(super) fn u32_flag(flags: &Flags, name: &str) -> Result<u32, Usage> {
    let raw = number(flags, name)?;
    u32::try_from(raw).map_err(|_| Usage(format!("{name} exceeds u32 range")))
}

pub(super) fn insert_number(
    body: &mut serde_json::Value,
    flags: &Flags,
    name: &str,
    field: &str,
) -> Result<(), Usage> {
    if flags.contains_key(name) {
        let value = number(flags, name)?;
        if let Some(object) = body.as_object_mut() {
            object.insert(field.into(), serde_json::json!(value));
        }
    }
    Ok(())
}

pub(super) fn is_hex_identity(value: &str) -> bool {
    value.len() == HEX_IDENTITY_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn identity(flags: &Flags, name: &str) -> Result<String, Usage> {
    let value = required(flags, name)?;
    if is_hex_identity(&value) {
        Ok(value)
    } else {
        Err(Usage(format!(
            "{name} must be a 64-character lowercase hex id"
        )))
    }
}

pub(super) fn machine_flag(flags: &Flags, name: &str) -> Result<String, Usage> {
    let value = required(flags, name)?;
    if crate::config::machine_label(&value) {
        Ok(value)
    } else {
        Err(Usage(format!("{name} must be a valid machine label")))
    }
}

pub(super) fn attempt_id_flag(flags: &Flags, name: &str) -> Result<String, Usage> {
    let value = required(flags, name)?;
    if !value.is_empty()
        && value.len() <= MAX_PATH_ID_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        Ok(value)
    } else {
        Err(Usage(format!("{name} must be a valid attempt id")))
    }
}

pub(super) fn optional_bool(flags: &Flags, name: &str) -> Result<bool, Usage> {
    match flags.get(name).map(String::as_str) {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(Usage(format!("{name} must be true or false"))),
    }
}

pub(super) fn strict_bool_flag(flags: &Flags, name: &str) -> Result<Option<bool>, Usage> {
    match flags.get(name).map(String::as_str) {
        None => Ok(None),
        Some("true") => Ok(Some(true)),
        Some("false") => Ok(Some(false)),
        Some(_) => Err(Usage(format!("{name} must be true or false"))),
    }
}

pub(super) fn safe_path_id(value: &str, label: &str) -> Result<String, Usage> {
    if !value.is_empty()
        && value.len() <= MAX_PATH_ID_LEN
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        Ok(value.to_owned())
    } else {
        Err(Usage(format!("{label} must be a valid path identifier")))
    }
}

pub(super) const fn resolve_wal_mode(config_wal_mode: Option<bool>, is_wal_allowed: bool) -> bool {
    if !is_wal_allowed {
        false
    } else if let Some(is_enabled) = config_wal_mode {
        is_enabled
    } else {
        true
    }
}
