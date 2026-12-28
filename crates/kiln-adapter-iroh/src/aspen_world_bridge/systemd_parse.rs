use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::MAX_ALIAS_HOPS;
use super::error::AspenBridgeError;

// ---------------------------------------------------------------------------
// 1. Static Systemd Unit DAG Deadlock Verifier
// ---------------------------------------------------------------------------

/// One directed ordering constraint (`from` MUST start BEFORE `to`) in the systemd DAG.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct SystemdDagEdge {
    pub from: String,
    pub to: String,
    pub reason: String,
}

/// One detected ordering cycle chain in the systemd unit dependency graph.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SystemdCycle {
    /// Closed cycle path `[u_0, u_1, ..., u_k, u_0]`.
    pub units: Vec<String>,
    /// Directed edge explanations corresponding to consecutive pairs in `units`.
    pub edges: Vec<SystemdDagEdge>,
}

/// Deterministic report produced by [`verify_systemd_unit_dag`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SystemdDagReport {
    pub schema: String,
    pub passed: bool,
    pub units_parsed: u64,
    pub fstab_mounts_parsed: u64,
    pub node_count: u64,
    pub edge_count: u64,
    pub masked_units: Vec<String>,
    pub cycles: Vec<SystemdCycle>,
    pub errors: Vec<String>,
    pub proof_digest_blake3: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ParsedSystemdUnit {
    pub(super) before: Vec<String>,
    pub(super) after: Vec<String>,
    pub(super) requires_mounts_for: Vec<String>,
    pub(super) aliases: Vec<String>,
    pub(super) default_dependencies: bool,
    pub(super) mount_what: Option<String>,
    pub(super) mount_where: Option<String>,
    pub(super) mount_type: Option<String>,
    pub(super) mount_options: Vec<String>,
    pub(super) exec_start: Vec<String>,
}

impl Default for ParsedSystemdUnit {
    fn default() -> Self {
        Self {
            before: Vec::new(),
            after: Vec::new(),
            requires_mounts_for: Vec::new(),
            aliases: Vec::new(),
            default_dependencies: true,
            mount_what: None,
            mount_where: None,
            mount_type: None,
            mount_options: Vec::new(),
            exec_start: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FstabMountEntry {
    pub(super) raw_what: String,
    pub(super) normalized_what: String,
    pub(super) mount_point: String,
    pub(super) fs_type: String,
    pub(super) options: Vec<String>,
    pub(super) mount_unit: String,
}

pub(super) struct LoadedGenerationUnits {
    pub(super) units: BTreeMap<String, ParsedSystemdUnit>,
    pub(super) template_sources: BTreeMap<String, Vec<String>>,
    pub(super) unit_aliases: BTreeMap<String, String>,
    pub(super) masked_units: BTreeSet<String>,
    pub(super) fstab_mounts: Vec<FstabMountEntry>,
    pub(super) errors: Vec<String>,
    pub(super) raw_content_entries: BTreeMap<String, Vec<u8>>,
}

/// Escape an absolute filesystem path into its systemd `.mount` unit name.
///
/// Mirrors `systemd-escape --path --suffix=mount`.
#[must_use]
pub fn systemd_escape_mount_path(path: &str) -> String {
    let normalized = normalize_mount_path(path);
    if normalized == "/" {
        return "-.mount".to_owned();
    }
    let trimmed = normalized.trim_start_matches('/');
    format!("{}.mount", systemd_escape_path_body(trimmed))
}

/// Escape a device path (e.g. `/dev/disk/by-uuid/ABCD-1234`) into its systemd `.device` unit name.
///
/// Mirrors `systemd-escape --path --suffix=device`.
#[must_use]
pub fn systemd_escape_device_path(device: &str) -> String {
    let trimmed = device.trim().trim_matches('/');
    format!("{}.device", systemd_escape_path_body(trimmed))
}

fn systemd_escape_path_body(trimmed_no_leading_slash: &str) -> String {
    let mut out = String::with_capacity(trimmed_no_leading_slash.len().saturating_add(16));
    let mut prev_slash = false;
    for (idx, byte) in trimmed_no_leading_slash.bytes().enumerate() {
        if byte == b'/' {
            if !prev_slash {
                out.push('-');
                prev_slash = true;
            }
            continue;
        }
        prev_slash = false;
        let is_plain = byte.is_ascii_alphanumeric()
            || byte == b'_'
            || byte == b':'
            || (byte == b'.' && idx > 0);
        if is_plain {
            out.push(char::from(byte));
        } else {
            out.push_str("\\x");
            out.push(lower_hex_digit(byte >> 4));
            out.push(lower_hex_digit(byte & 0x0f));
        }
    }
    out
}

fn lower_hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'a' + (nibble - 10)),
        _ => '0',
    }
}

pub(super) fn normalize_mount_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() || trimmed == "/" {
        return "/".to_owned();
    }
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_slash = false;
    for ch in trimmed.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
                prev_slash = true;
            }
        } else {
            prev_slash = false;
            out.push(ch);
        }
    }
    while out.len() > 1 && out.ends_with('/') {
        let _ = out.pop();
    }
    if !out.starts_with('/') {
        out.insert(0, '/');
    }
    out
}

pub(super) fn normalize_fstab_device(raw_what: &str) -> String {
    let unquoted = raw_what.trim().trim_matches('"').trim_matches('\'');
    if let Some(val) = unquoted.strip_prefix("UUID=") {
        return format!("/dev/disk/by-uuid/{}", val.trim_matches('"'));
    }
    if let Some(val) = unquoted.strip_prefix("PARTUUID=") {
        return format!("/dev/disk/by-partuuid/{}", val.trim_matches('"'));
    }
    if let Some(val) = unquoted.strip_prefix("LABEL=") {
        return format!("/dev/disk/by-label/{}", val.trim_matches('"'));
    }
    if let Some(val) = unquoted.strip_prefix("PARTLABEL=") {
        return format!("/dev/disk/by-partlabel/{}", val.trim_matches('"'));
    }
    unquoted.to_owned()
}

pub(super) fn is_udev_managed_device(normalized_what: &str) -> bool {
    normalized_what.starts_with("/dev/disk/by-")
        || normalized_what.starts_with("/dev/mapper/")
        || normalized_what.starts_with("/dev/nvme")
        || normalized_what.starts_with("/dev/sd")
        || normalized_what.starts_with("/dev/vd")
        || normalized_what.starts_with("/dev/mmcblk")
        || normalized_what.starts_with("/dev/md")
}

pub(super) fn is_network_filesystem(fs_type: &str, options: &[String]) -> bool {
    if options.iter().any(|opt| opt == "_netdev") {
        return true;
    }
    matches!(
        fs_type,
        "nfs" | "nfs4" | "cifs" | "smb3" | "sshfs" | "glusterfs" | "ceph" | "9p" | "virtiofs"
    )
}

pub(super) fn is_supported_unit_filename(name: &str) -> bool {
    name.ends_with(".service")
        || name.ends_with(".mount")
        || name.ends_with(".target")
        || name.ends_with(".socket")
}

/// Returns `true` for a systemd template unit filename such as `foo@.service`.
pub(super) fn is_template_unit_name(name: &str) -> bool {
    let Some((stem, _ext)) = name.rsplit_once('.') else {
        return false;
    };
    stem.ends_with('@') && stem.len() > 1
}

/// If `name` is a template instance such as `foo@bar.service`, returns
/// `Some(("foo@.service", "foo", "bar"))`.
pub(super) fn split_template_instance(name: &str) -> Option<(String, String, String)> {
    let (stem, ext) = name.rsplit_once('.')?;
    let (prefix, instance) = stem.split_once('@')?;
    if prefix.is_empty() || instance.is_empty() {
        return None;
    }
    Some((
        format!("{prefix}@.{ext}"),
        prefix.to_owned(),
        instance.to_owned(),
    ))
}

/// Expand core systemd template specifiers (`%i`, `%I`, `%p`, `%n`) in template unit text.
pub(super) fn expand_template_specifiers(
    raw: &str,
    full_unit: &str,
    prefix: &str,
    instance: &str,
) -> String {
    let unescaped_instance = instance.replace('-', "/");
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '%'
            && let Some(spec) = chars.next()
        {
            match spec {
                'i' => out.push_str(instance),
                'I' => out.push_str(&unescaped_instance),
                'p' => out.push_str(prefix),
                'n' => out.push_str(full_unit),
                '%' => out.push('%'),
                other => {
                    out.push('%');
                    out.push(other);
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) fn is_early_boot_core_service(unit_name: &str) -> bool {
    matches!(
        unit_name,
        "systemd-udevd.service"
            | "systemd-udev-trigger.service"
            | "systemd-udev-settle.service"
            | "systemd-journald.service"
            | "systemd-sysctl.service"
            | "systemd-tmpfiles-setup-dev.service"
            | "systemd-tmpfiles-setup-dev-early.service"
            | "systemd-remount-fs.service"
            | "systemd-modules-load.service"
            | "systemd-random-seed.service"
    )
}

pub(super) fn split_systemd_tokens(value: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\'
                    && q == '"'
                    && let Some(escaped) = chars.next()
                {
                    current.push(escaped);
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch.is_ascii_whitespace() {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                } else {
                    current.push(ch);
                }
            }
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn join_systemd_continuation_lines(raw: &str) -> Vec<String> {
    let mut logical_lines = Vec::new();
    let mut buffer = String::new();
    let mut continuing = false;

    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if !continuing
            && (trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';'))
        {
            continue;
        }
        if continuing && (trimmed.starts_with('#') || trimmed.starts_with(';')) {
            // Systemd ignores comment lines inside line continuations.
            continue;
        }
        if let Some(without_slash) = line.strip_suffix('\\') {
            if !buffer.is_empty() {
                buffer.push(' ');
            }
            buffer.push_str(without_slash.trim_end());
            continuing = true;
        } else if continuing {
            if !buffer.is_empty() {
                buffer.push(' ');
            }
            buffer.push_str(line.trim());
            logical_lines.push(std::mem::take(&mut buffer));
            continuing = false;
        } else {
            logical_lines.push(trimmed.to_owned());
        }
    }
    if continuing && !buffer.is_empty() {
        logical_lines.push(buffer);
    }
    logical_lines
}

pub(super) fn apply_systemd_unit_text(unit: &mut ParsedSystemdUnit, raw: &str) {
    let mut section = String::new();
    for line in join_systemd_continuation_lines(raw) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let inner = trimmed.trim_start_matches('[').trim_end_matches(']');
            section.clear();
            section.push_str(inner.trim());
            continue;
        }
        let Some((key_raw, value_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key_raw.trim();
        let value = value_raw.trim();

        match section.as_str() {
            "Unit" => match key {
                "Before" => {
                    if value.is_empty() {
                        unit.before.clear();
                    } else {
                        unit.before.extend(split_systemd_tokens(value));
                    }
                }
                "After" => {
                    if value.is_empty() {
                        unit.after.clear();
                    } else {
                        unit.after.extend(split_systemd_tokens(value));
                    }
                }
                "RequiresMountsFor" => {
                    if value.is_empty() {
                        unit.requires_mounts_for.clear();
                    } else {
                        unit.requires_mounts_for.extend(split_systemd_tokens(value));
                    }
                }
                "DefaultDependencies" => {
                    if let Some(parsed) = parse_systemd_bool(value) {
                        unit.default_dependencies = parsed;
                    }
                }
                _ => {}
            },
            "Mount" => match key {
                "What" => {
                    unit.mount_what = if value.is_empty() {
                        None
                    } else {
                        Some(value.to_owned())
                    };
                }
                "Where" => {
                    unit.mount_where = if value.is_empty() {
                        None
                    } else {
                        Some(normalize_mount_path(value))
                    };
                }
                "Type" => {
                    unit.mount_type = if value.is_empty() {
                        None
                    } else {
                        Some(value.to_owned())
                    };
                }
                "Options" => {
                    if value.is_empty() {
                        unit.mount_options.clear();
                    } else {
                        unit.mount_options = value
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .collect();
                    }
                }
                _ => {}
            },
            "Service" if key == "ExecStart" => {
                if value.is_empty() {
                    unit.exec_start.clear();
                } else {
                    unit.exec_start.push(value.to_owned());
                }
            }
            "Install" if key == "Alias" => {
                if value.is_empty() {
                    unit.aliases.clear();
                } else {
                    unit.aliases.extend(split_systemd_tokens(value));
                }
            }
            _ => {}
        }
    }
}

fn parse_systemd_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "yes" | "y" | "true" | "t" | "on" => Some(true),
        "0" | "no" | "n" | "false" | "f" | "off" => Some(false),
        _ => None,
    }
}

pub(super) fn parse_fstab_text(raw: &str) -> Vec<FstabMountEntry> {
    let mut entries = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_ascii_whitespace();
        let Some(what) = fields.next() else {
            continue;
        };
        let Some(where_raw) = fields.next() else {
            continue;
        };
        let Some(fs_type) = fields.next() else {
            continue;
        };
        let options_raw = fields.next().unwrap_or("defaults");
        if where_raw == "none" || fs_type == "swap" {
            continue;
        }
        let mount_point = normalize_mount_path(where_raw);
        let mount_unit = systemd_escape_mount_path(&mount_point);
        let normalized_what = normalize_fstab_device(what);
        let options = options_raw
            .split(',')
            .map(str::trim)
            .filter(|opt| !opt.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        entries.push(FstabMountEntry {
            raw_what: what.to_owned(),
            normalized_what,
            mount_point,
            fs_type: fs_type.to_owned(),
            options,
            mount_unit,
        });
    }
    entries
}

pub(super) fn is_masked_to_dev_null(path: &Path) -> Result<bool, AspenBridgeError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(AspenBridgeError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if !meta.file_type().is_symlink() {
        return Ok(false);
    }
    let target = fs::read_link(path).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    Ok(target == Path::new("/dev/null"))
}

pub(super) fn read_bounded_utf8_allowing_unit_symlink(
    path: &Path,
    max_bytes: u64,
) -> Result<String, AspenBridgeError> {
    let file = File::open(path).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    let mut bytes = Vec::new();
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited
        .read_to_end(&mut bytes)
        .map_err(|err| AspenBridgeError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
    let Ok(len_u64) = u64::try_from(bytes.len()) else {
        return Err(AspenBridgeError::InputTooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    };
    if len_u64 > max_bytes {
        return Err(AspenBridgeError::InputTooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    }
    String::from_utf8(bytes).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: format!("invalid UTF-8: {err}"),
    })
}

pub(super) fn read_bounded_regular_bytes(
    path: &Path,
    max_bytes: u64,
) -> Result<Vec<u8>, AspenBridgeError> {
    let pre_meta = fs::symlink_metadata(path).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    if pre_meta.file_type().is_symlink() || !pre_meta.is_file() {
        return Err(AspenBridgeError::Io {
            path: path.display().to_string(),
            detail: "refusing symlink or non-regular file".to_owned(),
        });
    }
    let file = File::open(path).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    let mut bytes = Vec::new();
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited
        .read_to_end(&mut bytes)
        .map_err(|err| AspenBridgeError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
    let Ok(len_u64) = u64::try_from(bytes.len()) else {
        return Err(AspenBridgeError::InputTooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    };
    if len_u64 > max_bytes {
        return Err(AspenBridgeError::InputTooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    }
    let post_meta = fs::symlink_metadata(path).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    if post_meta.file_type().is_symlink() || !post_meta.is_file() {
        return Err(AspenBridgeError::Io {
            path: path.display().to_string(),
            detail: "file changed to symlink or non-regular file during read".to_owned(),
        });
    }
    Ok(bytes)
}

pub(super) fn read_bounded_regular_utf8(
    path: &Path,
    max_bytes: u64,
) -> Result<String, AspenBridgeError> {
    let bytes = read_bounded_regular_bytes(path, max_bytes)?;
    String::from_utf8(bytes).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: format!("invalid UTF-8: {err}"),
    })
}

pub(super) fn resolve_unit_alias(name: &str, aliases: &BTreeMap<String, String>) -> String {
    let mut current = name;
    for _ in 0..MAX_ALIAS_HOPS {
        let Some(next) = aliases.get(current) else {
            break;
        };
        if next == current {
            break;
        }
        current = next.as_str();
    }
    current.to_owned()
}
