//! Shared argument types, flag parsing, and input validators.

const HEX_IDENTITY_LEN: usize = 64;
const MAX_PATH_ID_LEN: usize = 128;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Usage(pub(super) String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RunOptions {
    pub(super) config: std::path::PathBuf,
    pub(super) console_url: Option<String>,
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
    kiln_types::is_lowercase_hex_len(value, HEX_IDENTITY_LEN)
}

fn required_matching(
    flags: &Flags,
    name: &str,
    check: impl FnOnce(&str) -> bool,
    err_suffix: &str,
) -> Result<String, Usage> {
    let value = required(flags, name)?;
    if check(&value) {
        Ok(value)
    } else {
        Err(Usage(format!("{name} {err_suffix}")))
    }
}

pub(super) fn identity(flags: &Flags, name: &str) -> Result<String, Usage> {
    required_matching(
        flags,
        name,
        is_hex_identity,
        "must be a 64-character lowercase hex id",
    )
}

pub(super) fn machine_flag(flags: &Flags, name: &str) -> Result<String, Usage> {
    required_matching(
        flags,
        name,
        crate::config::machine_label,
        "must be a valid machine label",
    )
}

pub(super) fn attempt_id_flag(flags: &Flags, name: &str) -> Result<String, Usage> {
    required_matching(
        flags,
        name,
        |value| {
            !value.is_empty()
                && value.len() <= MAX_PATH_ID_LEN
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        },
        "must be a valid attempt id",
    )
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
    crate::service::tools::host::codec::valid_path_id(value, label).map_err(Usage)
}

pub(super) fn next_value<'a>(
    arguments: &'a [String],
    index: &mut usize,
    flag: &str,
) -> Result<&'a str, Usage> {
    let value = arguments
        .get(*index)
        .ok_or_else(|| Usage(format!("{flag} needs a value")))?;
    if value.starts_with("--") {
        return Err(Usage(format!("{flag} needs a value")));
    }
    *index = index.saturating_add(1);
    Ok(value.as_str())
}

pub(super) fn read_bounded_utf8_with_limit(
    path: &std::path::Path,
    max_bytes: usize,
) -> Result<String, String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path)
        .map_err(|err| format!("failed to open {}: {err}", path.display()))?;
    let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    if bytes.len() > max_bytes {
        return Err(format!("{} exceeds {max_bytes} byte bound", path.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8", path.display()))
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
