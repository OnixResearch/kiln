//! Shared pure-Rust utilities for Kiln GC tools and workflow helpers.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SHA256_HEX_LEN: usize = 64;

/// Resolve the user's home directory from `$HOME`.
pub fn resolve_home_dir() -> Option<PathBuf> {
    resolve_home_dir_from(std::env::var_os("HOME"))
}

pub(crate) fn resolve_home_dir_from(home: Option<std::ffi::OsString>) -> Option<PathBuf> {
    home.filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub(crate) fn next_flag_value(
    args: &[String],
    i: &mut usize,
    flag: &str,
) -> Result<String, String> {
    let Some(val) = args.get(i.saturating_add(1)) else {
        return Err(format!("{flag} requires a value"));
    };
    *i = i.saturating_add(2);
    Ok(val.clone())
}

/// Resolve the `vein` repository directory from explicit arg, `VEIN_DIR`,
/// `ONIX_RESEARCH_DIR`, or `$HOME/git/OnixResearch/vein`.
pub fn resolve_vein_dir(explicit: Option<&str>) -> Option<PathBuf> {
    resolve_vein_dir_with(explicit, |key| std::env::var_os(key))
}

fn resolve_vein_dir_with<F>(explicit: Option<&str>, get_env: F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<std::ffi::OsString>,
{
    if let Some(dir) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if let Some(dir) = get_env("VEIN_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if let Some(research_dir) = get_env("ONIX_RESEARCH_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(research_dir).join("vein"));
    }
    resolve_home_dir_from(get_env("HOME"))
        .map(|home| home.join("git").join("OnixResearch").join("vein"))
}

/// Resolve the fallback `vein` binary path inside `resolve_vein_dir(None)`.
pub fn resolve_vein_fallback() -> Option<PathBuf> {
    resolve_vein_fallback_with(|key| std::env::var_os(key))
}

fn resolve_vein_fallback_with<F>(get_env: F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<std::ffi::OsString>,
{
    resolve_vein_dir_with(None, get_env).map(|dir| dir.join("target/release/vein"))
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Pure-Rust FIPS 180-4 SHA-256 returning lowercase 64-char hex.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len().saturating_add(72));
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0x00);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (idx, word_bytes) in block.chunks_exact(4).enumerate() {
            if let (Some(slot), Ok(arr)) = (w.get_mut(idx), <[u8; 4]>::try_from(word_bytes)) {
                *slot = u32::from_be_bytes(arr);
            }
        }
        for i in 16usize..64 {
            let w15 = w.get(i.saturating_sub(15)).copied().unwrap_or(0);
            let w2 = w.get(i.saturating_sub(2)).copied().unwrap_or(0);
            let w16 = w.get(i.saturating_sub(16)).copied().unwrap_or(0);
            let w7 = w.get(i.saturating_sub(7)).copied().unwrap_or(0);
            let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
            let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
            if let Some(slot) = w.get_mut(i) {
                *slot = w16.wrapping_add(s0).wrapping_add(w7).wrapping_add(s1);
            }
        }

        let mut a = h.first().copied().unwrap_or(0);
        let mut b = h.get(1).copied().unwrap_or(0);
        let mut c = h.get(2).copied().unwrap_or(0);
        let mut d = h.get(3).copied().unwrap_or(0);
        let mut e = h.get(4).copied().unwrap_or(0);
        let mut f = h.get(5).copied().unwrap_or(0);
        let mut g = h.get(6).copied().unwrap_or(0);
        let mut hh = h.get(7).copied().unwrap_or(0);

        for (k_val, w_val) in K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(*k_val)
                .wrapping_add(*w_val);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        let deltas = [a, b, c, d, e, f, g, hh];
        for (slot, delta) in h.iter_mut().zip(deltas.iter()) {
            *slot = slot.wrapping_add(*delta);
        }
    }

    let mut out = String::with_capacity(SHA256_HEX_LEN);
    for word in &h {
        use std::fmt::Write as _;
        let _ = write!(out, "{word:08x}");
    }
    out
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let bytes =
        fs::read(path).map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    Ok(sha256_hex(&bytes))
}

/// Write a `sha256sum`-compatible manifest file (`<hex>  <path>\n`).
pub fn write_sha256_manifest(manifest_path: &Path, files: &[PathBuf]) -> Result<(), String> {
    let mut lines = Vec::with_capacity(files.len());
    for file in files {
        let digest = sha256_file_hex(file)?;
        lines.push(format!("{digest}  {}", file.display()));
    }
    let body = if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    };
    write_file_with_mode(manifest_path, body.as_bytes(), 0o444)
}

/// Verify a `sha256sum`-compatible manifest file in pure Rust.
pub fn verify_sha256_manifest(manifest_path: &Path, base_dir: Option<&Path>) -> Result<(), String> {
    let raw = fs::read_to_string(manifest_path)
        .map_err(|err| format!("failed to read {}: {err}", manifest_path.display()))?;
    let mut checked = 0usize;
    for (idx, raw_line) in raw.lines().enumerate() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let Some((digest_raw, path_raw)) = line.split_once("  ").or_else(|| line.split_once(" *"))
        else {
            return Err(format!(
                "{}:{}: malformed sha256 manifest line",
                manifest_path.display(),
                idx.saturating_add(1)
            ));
        };
        let expected = digest_raw.trim();
        let target = PathBuf::from(path_raw);
        let resolved = if target.is_absolute() {
            target
        } else if let Some(base) = base_dir {
            base.join(target)
        } else {
            target
        };
        let actual = sha256_file_hex(&resolved)?;
        if actual != expected {
            return Err(format!(
                "sha256 mismatch for {}: expected {expected}, got {actual}",
                resolved.display()
            ));
        }
        checked = checked.saturating_add(1);
    }
    if checked == 0 {
        return Err(format!(
            "empty sha256 manifest: {}",
            manifest_path.display()
        ));
    }
    Ok(())
}

/// Canonical JSON matching Python's `json.dumps(data, sort_keys=True, indent=2) + "\n"`.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical_value(value, 0, &mut out);
    out.push('\n');
    out
}

fn write_canonical_value(value: &Value, indent: usize, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => {
            if let Ok(encoded) = serde_json::to_string(s) {
                out.push_str(&encoded);
            } else {
                out.push_str("\"\"");
            }
        }
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            let child_indent = indent.saturating_add(2);
            for (idx, item) in items.iter().enumerate() {
                push_spaces(out, child_indent);
                write_canonical_value(item, child_indent, out);
                if idx.saturating_add(1) < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            push_spaces(out, indent);
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            let sorted: BTreeMap<&str, &Value> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            out.push_str("{\n");
            let child_indent = indent.saturating_add(2);
            let total = sorted.len();
            for (idx, (k, v)) in sorted.into_iter().enumerate() {
                push_spaces(out, child_indent);
                if let Ok(encoded_k) = serde_json::to_string(k) {
                    out.push_str(&encoded_k);
                } else {
                    out.push_str("\"\"");
                }
                out.push_str(": ");
                write_canonical_value(v, child_indent, out);
                if idx.saturating_add(1) < total {
                    out.push(',');
                }
                out.push('\n');
            }
            push_spaces(out, indent);
            out.push('}');
        }
    }
}

fn push_spaces(out: &mut String, count: usize) {
    for _ in 0..count {
        out.push(' ');
    }
}

pub fn write_canonical_json_file(
    path: &Path,
    value: &Value,
    mode: Option<u32>,
) -> Result<(), String> {
    let encoded = canonical_json(value);
    match mode {
        Some(m) => write_file_with_mode(path, encoded.as_bytes(), m),
        None => write_file_plain(path, encoded.as_bytes()),
    }
}

pub fn write_file_plain(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create parent dir for {}: {err}", path.display()))?;
    }
    fs::write(path, content).map_err(|err| format!("failed to write {}: {err}", path.display()))
}

pub fn write_file_with_mode(path: &Path, content: &[u8], mode: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create parent dir for {}: {err}", path.display()))?;
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .map_err(|err| format!("failed to open {} for write: {err}", path.display()))?;
    file.write_all(content)
        .map_err(|err| format!("failed to write {}: {err}", path.display()))?;
    let readonly = (mode & 0o222) == 0;
    if readonly && let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_readonly(true);
        fs::set_permissions(path, perms)
            .map_err(|err| format!("failed to set readonly on {}: {err}", path.display()))?;
    }
    Ok(())
}

/// Atomically create a private temporary directory under `std::env::temp_dir()`.
pub fn create_private_temp_dir(prefix: &str) -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    let pid = std::process::id();
    for _ in 0..1024 {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seed = format!("{prefix}-{pid}-{seq}-{nanos}");
        let tag = blake3::hash(seed.as_bytes()).to_hex();
        let short = tag.as_str().get(..10).unwrap_or("0000000000");
        let candidate = base.join(format!("{prefix}{short}"));
        match fs::create_dir(&candidate) {
            Ok(()) => {
                return fs::canonicalize(&candidate).map_err(|err| {
                    format!("failed to canonicalize {}: {err}", candidate.display())
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "failed to create temp dir {}: {err}",
                    candidate.display()
                ));
            }
        }
    }
    Err(format!("exhausted temp dir attempts for prefix {prefix}"))
}

/// Validate that a directory exists and is not a symlink, returning its canonical path.
pub fn validate_owner_private_dir(path: &Path, _check_mode: bool) -> Result<PathBuf, String> {
    let meta = fs::symlink_metadata(path).map_err(|_| {
        format!(
            "invalid RUN_DIR (missing or unreadable): {}",
            path.display()
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!("invalid RUN_DIR: {}", path.display()));
    }
    fs::canonicalize(path)
        .map_err(|err| format!("failed to resolve RUN_DIR {}: {err}", path.display()))
}

fn non_symlink_file_len(path: &Path) -> Option<u64> {
    let meta = fs::symlink_metadata(path).ok()?;
    (!meta.file_type().is_symlink() && meta.is_file()).then_some(meta.len())
}

pub fn is_non_symlink_file(path: &Path) -> bool {
    non_symlink_file_len(path).is_some()
}

pub fn is_non_symlink_nonempty_file(path: &Path) -> bool {
    non_symlink_file_len(path).is_some_and(|len| len > 0)
}

/// Current UTC time formatted as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn utc_now_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_secs_iso8601(secs)
}

/// Format UTC timestamp as compact `YYYYMMDDTHHMMSSZ` (used for hillclimb/arena run IDs).
pub fn utc_now_compact() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (year, month, day, hour, minute, second) = civil_from_unix_secs(secs);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

pub fn format_unix_secs_iso8601(secs: u64) -> String {
    let (year, month, day, hour, minute, second) = civil_from_unix_secs(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's civil-from-days algorithm for UTC epoch seconds.
fn civil_from_unix_secs(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = (rem / 3_600) as u32;
    let minute = ((rem % 3_600) / 60) as u32;
    let second = (rem % 60) as u32;

    let z = days.saturating_add(719_468);
    let era = if z >= 0 { z } else { z.saturating_sub(146_096) } / 146_097;
    let doe = (z.saturating_sub(era.saturating_mul(146_097))) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64).saturating_add(era.saturating_mul(400));
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y.saturating_add(1) } else { y };
    (year, m as u32, d as u32, hour, minute, second)
}

pub fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

pub fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Validate strict ISO-8601 UTC timestamp `YYYY-MM-DDTHH:MM:SS(.frac)?(Z|+00:00)`.
pub fn is_valid_iso8601_utc(value: &str) -> bool {
    let rest = if let Some(r) = value.strip_suffix('Z') {
        r
    } else if let Some(r) = value.strip_suffix("+00:00") {
        r
    } else {
        return false;
    };

    let (main_part, frac_part) = match rest.split_once('.') {
        Some((m, f)) => (m, Some(f)),
        None => (rest, None),
    };

    if let Some(frac) = frac_part
        && (frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }

    if main_part.len() != 19 || !main_part.is_ascii() {
        return false;
    }
    let bytes = main_part.as_bytes();
    let check_sep = |idx: usize, expected: u8| bytes.get(idx).copied() == Some(expected);
    if !check_sep(4, b'-')
        || !check_sep(7, b'-')
        || !check_sep(10, b'T')
        || !check_sep(13, b':')
        || !check_sep(16, b':')
    {
        return false;
    }

    let parse_num = |start: usize, end: usize| -> Option<u32> {
        let s = main_part.get(start..end)?;
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u32>().ok()
    };

    let (Some(year), Some(month), Some(day), Some(hour), Some(min), Some(sec)) = (
        parse_num(0, 4),
        parse_num(5, 7),
        parse_num(8, 10),
        parse_num(11, 13),
        parse_num(14, 16),
        parse_num(17, 19),
    ) else {
        return false;
    };

    if !(1..=12).contains(&month) {
        return false;
    }
    let max_day = days_in_month(year, month);
    if day < 1 || day > max_day {
        return false;
    }
    hour <= 23 && min <= 59 && sec <= 59
}

/// Check whether any path component relative to `repo_resolved` is a symlink.
pub fn has_symlink_component(repo_resolved: &Path, rel_posix: &str) -> bool {
    let mut cur = repo_resolved.to_path_buf();
    for part in rel_posix.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        cur.push(part);
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return true;
        }
    }
    false
}

/// Normalize a POSIX path like Python's `posixpath.normpath`.
pub fn posix_normpath(path: &str) -> String {
    if path.is_empty() {
        return String::from(".");
    }
    let initial_slashes = if path.starts_with('/') {
        if path.starts_with("//") && !path.starts_with("///") {
            2
        } else {
            1
        }
    } else {
        0
    };
    let mut stack: Vec<&str> = Vec::new();
    for comp in path.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp != ".."
            || (initial_slashes == 0 && stack.is_empty())
            || stack.last().copied() == Some("..")
        {
            stack.push(comp);
        } else if !stack.is_empty() {
            stack.pop();
        }
    }
    let mut out = String::new();
    for _ in 0..initial_slashes {
        out.push('/');
    }
    out.push_str(&stack.join("/"));
    if out.is_empty() {
        String::from(".")
    } else {
        out
    }
}

pub fn path_to_posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Canonicalize a repo-relative path, rejecting absolute paths, `..`, backslashes, symlinks, and non-files.
pub fn canonicalize_safe_repo_file(repo: &Path, raw_rel: &str) -> Option<String> {
    if raw_rel.is_empty() || raw_rel.starts_with('/') || raw_rel.contains('\\') {
        return None;
    }
    let mut parts = Vec::new();
    for comp in Path::new(raw_rel).components() {
        match comp {
            Component::Normal(os) => {
                let s = os.to_str()?;
                if s.is_empty() {
                    return None;
                }
                parts.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut cur = repo.to_path_buf();
    for pt in &parts {
        cur.push(pt);
        let meta = fs::symlink_metadata(&cur).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
    }
    if !cur.is_file() {
        return None;
    }
    let resolved = fs::canonicalize(&cur).ok()?;
    let rel = resolved.strip_prefix(repo).ok()?;
    Some(path_to_posix(rel))
}

/// Find an executable in `$PATH`.
pub fn which_executable(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return fs::canonicalize(&candidate).ok().or(Some(candidate));
        }
    }
    None
}

pub fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).map(|m| m.is_file()).unwrap_or(false)
}

/// Configure `cargo` subprocess environment portably (target dir, incremental=0, PATH, OpenSSL/pkg-config).
pub fn configure_cargo_cmd(cmd: &mut Command, target_repo: &Path) {
    cmd.env("CARGO_TARGET_DIR", target_repo.join("target"));
    cmd.env("CARGO_INCREMENTAL", "0");

    let mut path_entries: Vec<PathBuf> = vec![
        target_repo.join("target/release"),
        target_repo.join("target/debug"),
    ];
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        path_entries.push(PathBuf::from(home).join(".local/bin"));
    }

    let need_ossl = std::env::var_os("OPENSSL_INCLUDE_DIR").is_none_or(|v| v.is_empty())
        || std::env::var_os("OPENSSL_LIB_DIR").is_none_or(|v| v.is_empty());

    if need_ossl && let Ok(entries) = fs::read_dir("/nix/store") {
        let mut ossl_dev: Option<PathBuf> = None;
        let mut ossl_lib: Option<PathBuf> = None;
        let mut pkgcfg_bin: Option<PathBuf> = None;
        let mut names: Vec<(String, PathBuf)> = entries
            .flatten()
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, p) in names {
            if name.contains("-openssl-") && name.ends_with("-dev") && !name.contains("musl") {
                if p.join("include").is_dir() {
                    ossl_dev = Some(p);
                }
            } else if name.contains("-openssl-") && !name.contains("musl") && ossl_lib.is_none() {
                if p.join("lib/libssl.so").exists() {
                    ossl_lib = Some(p);
                }
            } else if name.contains("-pkg-config-wrapper-") && p.join("bin").is_dir() {
                pkgcfg_bin = Some(p.join("bin"));
            }
        }
        if let Some(pb) = pkgcfg_bin {
            path_entries.push(pb);
        }
        if let Some(dev) = ossl_dev {
            cmd.env("OPENSSL_INCLUDE_DIR", dev.join("include"));
            let pc = dev.join("lib/pkgconfig");
            let mut pc_paths = vec![pc];
            if let Some(existing) = std::env::var_os("PKG_CONFIG_PATH") {
                pc_paths.extend(std::env::split_paths(&existing));
            }
            if let Ok(joined) = std::env::join_paths(pc_paths) {
                cmd.env("PKG_CONFIG_PATH", joined);
            }
        }
        if let Some(lib) = ossl_lib {
            cmd.env("OPENSSL_LIB_DIR", lib.join("lib"));
        }
    }

    if let Some(existing_path) = std::env::var_os("PATH") {
        path_entries.extend(std::env::split_paths(&existing_path));
    }
    if let Ok(joined) = std::env::join_paths(path_entries) {
        cmd.env("PATH", joined);
    }
}

pub fn run_cargo_capture(
    args: &[&str],
    target_repo: &Path,
    cwd: &Path,
) -> Result<(i32, String, String), String> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(cwd);
    cmd.args(args);
    configure_cargo_cmd(&mut cmd, target_repo);
    let out = cmd
        .output()
        .map_err(|err| format!("failed to execute cargo: {err}"))?;
    Ok((
        out.status.code().unwrap_or(1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// Resolve an installed `vein` binary or build it from `vein_dir` if absent.
pub fn resolve_or_build_vein(
    vein_bin_opt: Option<&str>,
    vein_dir_opt: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(hit) = resolve_vein_bin(vein_bin_opt) {
        return Ok(hit);
    }
    let vdir = resolve_vein_dir(vein_dir_opt)
        .ok_or_else(|| String::from("vein binary not found and VEIN_DIR/HOME is not set"))?;
    let rel_bin = vdir.join("target/release/vein");
    if is_executable_file(&rel_bin) {
        return Ok(fs::canonicalize(&rel_bin).unwrap_or(rel_bin));
    }
    let manifest = vdir.join("Cargo.toml");
    if !manifest.is_file() {
        return Err(format!(
            "vein binary not found and {} is missing",
            manifest.display()
        ));
    }
    let manifest_str = manifest.to_string_lossy().into_owned();
    let (rc, _, stderr) = run_cargo_capture(
        &[
            "build",
            "--locked",
            "--release",
            "--manifest-path",
            &manifest_str,
            "--bin",
            "vein",
        ],
        &vdir,
        &vdir,
    )?;
    if rc != 0 || !is_executable_file(&rel_bin) {
        return Err(format!(
            "failed to build vein from {}: {}",
            vdir.display(),
            stderr.trim()
        ));
    }
    Ok(fs::canonicalize(&rel_bin).unwrap_or(rel_bin))
}

/// Resolve the `vein` binary from explicit arg, `$PATH`, or default fallback.
pub fn resolve_vein_bin(explicit: Option<&str>) -> Option<PathBuf> {
    if let Some(exp) = explicit
        && !exp.is_empty()
    {
        let cand = PathBuf::from(exp);
        if is_executable_file(&cand) {
            return fs::canonicalize(&cand).ok().or(Some(cand));
        }
        if !exp.contains('/') {
            return which_executable(exp);
        }
        return None;
    }
    if let Some(hit) = which_executable("vein") {
        return Some(hit);
    }
    if let Some(fallback) = resolve_vein_fallback()
        && is_executable_file(&fallback)
    {
        return fs::canonicalize(&fallback).ok().or(Some(fallback));
    }
    None
}

/// Extract `[package].name` from a `Cargo.toml` file using the `toml` crate.
pub fn extract_toml_pkg_name(path: &Path) -> Result<String, String> {
    let raw = fs::read_to_string(path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    let doc: toml::Value = toml::from_str(&raw)
        .map_err(|err| format!("failed to parse TOML {}: {err}", path.display()))?;
    let name = doc
        .get("package")
        .and_then(toml::Value::as_table)
        .and_then(|pkg| pkg.get("name"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing [package].name in {}", path.display()))?;
    Ok(name.to_owned())
}

/// Extract `KEY=VALUE` from text lines (first non-empty match or exact match).
pub fn find_kv_in_text(text: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    for line in text.lines() {
        let trimmed = line.trim_end_matches('\r');
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            let val = rest.trim();
            if !val.is_empty() {
                return Some(val.to_owned());
            }
        }
    }
    None
}

/// Parse context from stdin (`KEY=VALUE` lines or JSON object) filtered by `allowed_keys`.
pub fn parse_kv_or_json_context(text: &str, allowed_keys: &[&str]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return out;
    }
    if trimmed.starts_with('{')
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
    {
        for (k, v) in map {
            if allowed_keys.contains(&k.as_str()) && !v.is_null() {
                let s = match v {
                    Value::String(st) => st,
                    other => other.to_string(),
                };
                out.insert(k, s);
            }
        }
        return out;
    }
    for line in trimmed.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            if allowed_keys.contains(&key) {
                out.insert(key.to_owned(), v.trim().to_owned());
            }
        }
    }
    out
}

/// Extract labeled arms from a Lattice `merge(collect)` JSON array or object.
pub fn parse_merge_arms(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|err| format!("invalid merge JSON payload: {err}"))?;
    let mut arms = BTreeMap::new();
    match val {
        Value::Array(items) => {
            for item in items {
                if let Value::Object(obj) = item
                    && let (Some(Value::String(label)), Some(Value::String(v))) =
                        (obj.get("label"), obj.get("value"))
                {
                    arms.insert(label.clone(), v.clone());
                }
            }
            Ok(arms)
        }
        Value::Object(obj) => {
            for (k, v) in obj {
                match v {
                    Value::String(s) => {
                        arms.insert(k, s);
                    }
                    Value::Object(inner) => {
                        if let Some(Value::String(s)) = inner.get("value") {
                            arms.insert(k, s.clone());
                        }
                    }
                    _ => {}
                }
            }
            Ok(arms)
        }
        _ => Err(String::from("merge payload must be JSON list or object")),
    }
}

/// Validate Vein `AnalysisReport` counters and matches array (or optional empty-crate skip record).
pub fn validate_vein_report_value(val: &Value, allow_empty_skip: bool) -> Result<(), String> {
    let Some(obj) = val.as_object() else {
        return Err(String::from("vein report is not a JSON object"));
    };
    if allow_empty_skip && is_empty_vein_skip_object(obj) {
        return Ok(());
    }
    let fi = strict_u64(obj.get("files_indexed"))
        .ok_or_else(|| String::from("vein report invalid files_indexed"))?;
    if fi < 1 {
        return Err(format!("vein report files_indexed={fi} (< 1)"));
    }
    let pe = strict_u64(obj.get("files_skipped_parse_error"))
        .ok_or_else(|| String::from("vein report invalid files_skipped_parse_error"))?;
    if pe != 0 {
        return Err(format!("vein report files_skipped_parse_error={pe} (> 0)"));
    }
    let _ui = strict_u64(obj.get("units_indexed"))
        .ok_or_else(|| String::from("vein report invalid units_indexed"))?;
    let Some(matches) = obj.get("matches").and_then(Value::as_array) else {
        return Err(String::from("vein report missing matches array"));
    };
    if !matches.iter().all(Value::is_object) {
        return Err(String::from("vein report matches must contain objects"));
    }
    Ok(())
}

pub fn is_empty_vein_skip_object(obj: &Map<String, Value>) -> bool {
    obj.len() == 3
        && obj
            .get("matches")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        && obj.get("scope").and_then(Value::as_str) == Some("no_touched_crates")
        && obj.get("skipped").and_then(Value::as_bool) == Some(true)
}

pub fn strict_u64(val: Option<&Value>) -> Option<u64> {
    match val {
        Some(Value::Number(n)) => n.as_u64(),
        _ => None,
    }
}

/// Parse `test result: (ok|FAILED). (\d+) passed; (\d+) failed;` summaries from cargo test output.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CargoTestSummary {
    pub total_passed: u64,
    pub total_failed: u64,
    pub any_failed_status: bool,
    pub matched_blocks: usize,
}

pub fn parse_cargo_test_summary(text: &str) -> CargoTestSummary {
    let mut summary = CargoTestSummary::default();
    let needle = "test result:";
    for line in text.lines() {
        let Some(pos) = line.find(needle) else {
            continue;
        };
        let rest = line
            .get(pos.saturating_add(needle.len())..)
            .unwrap_or("")
            .trim_start();
        let (is_ok, after_status) = if let Some(r) = rest.strip_prefix("ok.") {
            (true, r)
        } else if let Some(r) = rest.strip_prefix("FAILED.") {
            (false, r)
        } else {
            continue;
        };
        let after_status = after_status.trim_start();
        let Some((passed_str, after_passed)) = after_status.split_once("passed;") else {
            continue;
        };
        let Ok(passed) = passed_str.trim().parse::<u64>() else {
            continue;
        };
        let Some((failed_str, _)) = after_passed.trim_start().split_once("failed;") else {
            continue;
        };
        let Ok(failed) = failed_str.trim().parse::<u64>() else {
            continue;
        };
        summary.total_passed = summary.total_passed.saturating_add(passed);
        summary.total_failed = summary.total_failed.saturating_add(failed);
        if !is_ok {
            summary.any_failed_status = true;
        }
        summary.matched_blocks = summary.matched_blocks.saturating_add(1);
    }
    summary
}

/// Parse `git status --porcelain=v1 -z -uall` output for untracked non-`target/` files.
pub fn parse_untracked_porcelain_z(raw_bytes: &[u8]) -> Result<Vec<String>, String> {
    let text = std::str::from_utf8(raw_bytes)
        .map_err(|err| format!("git status -z invalid UTF-8: {err}"))?;
    let tokens: Vec<&str> = text.split('\0').collect();
    let mut i = 0usize;
    let mut untracked = Vec::new();
    while let Some(&entry) = tokens.get(i) {
        if entry.is_empty() {
            break;
        }
        i = i.saturating_add(1);
        if entry.len() < 4 {
            continue;
        }
        let code = entry.get(..2).unwrap_or("");
        let rel = entry.get(3..).unwrap_or("");
        let code_bytes = code.as_bytes();
        let is_rc = |b: Option<&u8>| matches!(b, Some(b'R' | b'C'));
        if is_rc(code_bytes.first()) || is_rc(code_bytes.get(1)) {
            i = i.saturating_add(1);
        }
        if code == "??" && !rel.starts_with("target/") {
            untracked.push(rel.to_owned());
        }
    }
    Ok(untracked)
}

/// Parse `git diff --name-status -z` output into changed paths.
pub fn parse_name_status_z(raw_bytes: &[u8]) -> Result<Vec<String>, String> {
    let text = std::str::from_utf8(raw_bytes)
        .map_err(|err| format!("git diff --name-status -z invalid UTF-8: {err}"))?;
    let tokens: Vec<&str> = text.split('\0').collect();
    let mut i = 0usize;
    let mut paths = Vec::new();
    while let Some(&code) = tokens.get(i) {
        if code.is_empty() {
            break;
        }
        i = i.saturating_add(1);
        if code.starts_with('R') || code.starts_with('C') {
            let (Some(&p1), Some(&p2)) = (tokens.get(i), tokens.get(i.saturating_add(1))) else {
                return Err(String::from("malformed rename/copy entry"));
            };
            paths.push(p1.to_owned());
            paths.push(p2.to_owned());
            i = i.saturating_add(2);
        } else {
            let Some(&p) = tokens.get(i) else {
                return Err(String::from("malformed name-status entry"));
            };
            paths.push(p.to_owned());
            i = i.saturating_add(1);
        }
    }
    Ok(paths)
}

pub fn is_forbidden_agent_path(p: &str) -> bool {
    p == "flake.lock"
        || p == "crates/kiln-conformance/tests/repo_invariants.rs"
        || p.starts_with("crates/kiln-conformance/")
        || p.starts_with("tools/")
        || p.starts_with("workflows/")
}

pub fn allowed_worktree_root() -> Result<PathBuf, String> {
    let base = match std::env::var_os("ONIX_WORKTREE_ROOT") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| String::from("HOME is not set"))?;
            home.join(".local/state/worktrees")
        }
    };
    let resolved_base = fs::canonicalize(&base).unwrap_or(base);
    Ok(resolved_base.join("OnixResearch").join("kiln"))
}

pub fn validate_worktree_child(wt_path: &Path) -> Result<PathBuf, String> {
    let root = allowed_worktree_root()?;
    let meta = fs::symlink_metadata(wt_path)
        .map_err(|_| format!("invalid worktree path: {}", wt_path.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!("invalid worktree path: {}", wt_path.display()));
    }
    let resolved = fs::canonicalize(wt_path)
        .map_err(|err| format!("failed to canonicalize {}: {err}", wt_path.display()))?;
    if resolved == root {
        return Err(String::from("worktree path must be a strict child"));
    }
    resolved.strip_prefix(&root).map_err(|_| {
        format!(
            "worktree path {} escapes allowed root {}",
            resolved.display(),
            root.display()
        )
    })?;
    Ok(resolved)
}

pub fn remove_allocated_worktree(
    kiln_dir: &Path,
    wt_str: &str,
    allocated: &BTreeSet<String>,
) -> Option<String> {
    if wt_str.is_empty() || !allocated.contains(wt_str) {
        return None;
    }
    let p = Path::new(wt_str);
    let Ok(lst) = fs::symlink_metadata(p) else {
        return None;
    };
    if lst.file_type().is_symlink() || !lst.is_dir() {
        return Some(format!("unsafe_worktree_path:{wt_str}"));
    }
    let Ok(allowed_root) = allowed_worktree_root() else {
        return Some(format!("allowed_root_failed:{wt_str}"));
    };
    let Ok(rp) = fs::canonicalize(p) else {
        return Some(format!("canonicalize_failed:{wt_str}"));
    };
    let kiln_resolved = fs::canonicalize(kiln_dir).unwrap_or_else(|_| kiln_dir.to_path_buf());
    if rp == allowed_root || rp == kiln_resolved || rp.strip_prefix(&allowed_root).is_err() {
        return Some(format!("unsafe_worktree_path:{wt_str}"));
    }
    match Command::new("git")
        .arg("-C")
        .arg(kiln_dir)
        .args(["worktree", "remove", "--force"])
        .arg(&rp)
        .output()
    {
        Ok(out) if out.status.success() => None,
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let msg = if !stderr.trim().is_empty() {
                stderr.trim().to_owned()
            } else if !stdout.trim().is_empty() {
                stdout.trim().to_owned()
            } else {
                String::from("git worktree remove failed")
            };
            eprintln!(
                "error: git worktree remove failed for {}: {msg}",
                rp.display()
            );
            Some(format!("worktree_remove_failed:{wt_str}:{msg}"))
        }
        Err(err) => {
            eprintln!("error: failed removing worktree {wt_str}: {err}");
            Some(format!("worktree_remove_exception:{wt_str}:{err}"))
        }
    }
}

/// Derive affected crates + workspace-level flag from changed repo-relative paths.
pub fn derive_affected_crates_from_paths(
    worktree: &Path,
    changed_files: &[String],
) -> (Vec<String>, bool) {
    let mut crates = BTreeSet::new();
    let mut workspace_level = false;
    for rel in changed_files {
        let mut parts = rel.split('/');
        let first = parts.next();
        let second = parts.next();
        if let (Some("crates"), Some(dir_name)) = (first, second)
            && !dir_name.is_empty()
        {
            let toml_path = worktree.join("crates").join(dir_name).join("Cargo.toml");
            if toml_path.is_file() {
                match extract_toml_pkg_name(&toml_path) {
                    Ok(name) => {
                        crates.insert(name);
                    }
                    Err(_) => workspace_level = true,
                }
            } else {
                workspace_level = true;
            }
        } else {
            workspace_level = true;
        }
    }
    (crates.into_iter().collect(), workspace_level)
}

pub fn copy_with_mode(src: &Path, dst: &Path, mode: u32) -> Result<(), String> {
    let bytes = fs::read(src).map_err(|err| format!("failed to read {}: {err}", src.display()))?;
    write_file_with_mode(dst, &bytes, mode)
}

pub fn resolve_worktree_gc_bin(repo: &Path) -> Result<PathBuf, String> {
    if let Some(hit) = which_executable("onix-worktree-gc") {
        return Ok(hit);
    }
    let fallback = repo.join("tools/onix-worktree-gc");
    if is_executable_file(&fallback) {
        return Ok(fallback);
    }
    Err(format!(
        "onix-worktree-gc not found in PATH or {}",
        fallback.display()
    ))
}

pub fn run_cmd_raw(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
) -> Result<(i32, Vec<u8>, Vec<u8>), String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let out = cmd
        .output()
        .map_err(|err| format!("failed to execute {program}: {err}"))?;
    Ok((out.status.code().unwrap_or(1), out.stdout, out.stderr))
}

pub fn resolve_or_create_run_dir(
    ctx: &BTreeMap<String, String>,
    prefix: &str,
) -> Result<(PathBuf, bool), String> {
    if let Some(rd) = ctx.get("RUN_DIR").filter(|s| !s.is_empty()) {
        let resolved = validate_owner_private_dir(Path::new(rd), true)?;
        Ok((resolved, false))
    } else {
        let dir = create_private_temp_dir(prefix)?;
        Ok((dir, true))
    }
}

pub fn resolve_jj_commit_id(repo: &Path, rev: &str) -> Result<String, String> {
    let (rc, stdout, stderr) = run_cmd_capture(
        "jj",
        &["log", "-r", rev, "--no-graph", "-T", "commit_id"],
        Some(repo),
    )?;
    let first = stdout
        .lines()
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if rc != 0 {
        return Err(format!("failed to resolve {rev} via jj: {}", stderr.trim()));
    }
    first
        .map(str::to_owned)
        .ok_or_else(|| format!("empty commit_id from jj log -r {rev}"))
}

/// Build a `Command` for a tool path, dispatching `#!/usr/bin/env nu` scripts through `nu`
/// portably without relying on executable permission bits.
pub fn tool_command(tool: &Path) -> Command {
    if let Ok(mut file) = fs::File::open(tool) {
        let mut head = [0u8; 32];
        if let Ok(n) = std::io::Read::read(&mut file, &mut head)
            && head
                .get(..n)
                .is_some_and(|s| s.starts_with(b"#!/usr/bin/env nu"))
        {
            let mut cmd = Command::new("nu");
            cmd.arg(tool);
            return cmd;
        }
    }
    Command::new(tool)
}

pub fn run_cmd_capture(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
) -> Result<(i32, String, String), String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let out = cmd
        .output()
        .map_err(|err| format!("failed to execute {program}: {err}"))?;
    let code = out.status.code().unwrap_or(1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    Ok((code, stdout, stderr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn iso8601_validation_and_formatting() {
        assert_eq!(format_unix_secs_iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(
            format_unix_secs_iso8601(1_796_599_200),
            "2026-12-06T23:20:00Z"
        );
        assert!(is_valid_iso8601_utc("2026-12-06T00:00:00Z"));
        assert!(is_valid_iso8601_utc("2024-02-29T23:59:59.123456+00:00"));
        assert!(!is_valid_iso8601_utc("2026-02-29T00:00:00Z"));
        assert!(!is_valid_iso8601_utc("2026-12-06T00:00:00+01:00"));
        assert!(!is_valid_iso8601_utc("not-a-timestamp"));
        assert!(!is_valid_iso8601_utc("2026-13-01T00:00:00Z"));
        assert!(!is_valid_iso8601_utc("2026-12-06T24:00:00Z"));
    }

    #[test]
    fn canonical_json_sorts_nested_keys() {
        let v = serde_json::json!({"z": 1, "a": {"d": true, "b": []}});
        assert_eq!(
            canonical_json(&v),
            "{\n  \"a\": {\n    \"b\": [],\n    \"d\": true\n  },\n  \"z\": 1\n}\n"
        );
    }

    #[test]
    fn cargo_test_summary_parser_counts_multiple_blocks() {
        let out = "running 2 tests\ntest result: ok. 2 passed; 0 failed; 0 ignored;\ntest result: ok. 3 passed; 0 failed; 0 ignored;\n";
        let s = parse_cargo_test_summary(out);
        assert_eq!(s.total_passed, 5);
        assert_eq!(s.total_failed, 0);
        assert!(!s.any_failed_status);
        assert_eq!(s.matched_blocks, 2);
    }

    #[test]
    fn resolve_vein_dir_uses_home_relative_default_and_env_overrides() {
        use std::ffi::OsString;

        let default_dir = resolve_vein_dir_with(None, |key| match key {
            "HOME" => Some(OsString::from("/tmp/alice-home")),
            _ => None,
        });
        assert_eq!(
            default_dir,
            Some(PathBuf::from("/tmp/alice-home/git/OnixResearch/vein"))
        );

        let research_override = resolve_vein_dir_with(None, |key| match key {
            "HOME" => Some(OsString::from("/tmp/alice-home")),
            "ONIX_RESEARCH_DIR" => Some(OsString::from("/srv/OnixResearch")),
            _ => None,
        });
        assert_eq!(
            research_override,
            Some(PathBuf::from("/srv/OnixResearch/vein"))
        );

        let vein_override = resolve_vein_dir_with(None, |key| match key {
            "HOME" => Some(OsString::from("/tmp/alice-home")),
            "ONIX_RESEARCH_DIR" => Some(OsString::from("/srv/OnixResearch")),
            "VEIN_DIR" => Some(OsString::from("/opt/vein")),
            _ => None,
        });
        assert_eq!(vein_override, Some(PathBuf::from("/opt/vein")));

        let explicit = resolve_vein_dir_with(Some("/custom/vein"), |key| match key {
            "VEIN_DIR" => Some(OsString::from("/opt/vein")),
            _ => None,
        });
        assert_eq!(explicit, Some(PathBuf::from("/custom/vein")));

        let fallback = resolve_vein_fallback_with(|key| match key {
            "HOME" => Some(OsString::from("/tmp/alice-home")),
            _ => None,
        });
        assert_eq!(
            fallback,
            Some(PathBuf::from(
                "/tmp/alice-home/git/OnixResearch/vein/target/release/vein"
            ))
        );
    }
}
