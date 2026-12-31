//! Shared pure helpers for Kiln's Rust operations CLIs.

use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Returns `true` for C0, DEL, or C1 control characters.
#[must_use]
pub fn is_control_char(ch: char) -> bool {
    let code = u32::from(ch);
    code <= 0x1F || code == 0x7F || (0x80..=0x9F).contains(&code)
}

/// Collapse control characters and whitespace into single ASCII spaces, truncated to `max_bytes` UTF-8.
#[must_use]
pub fn sanitize_single_line(text: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    let mut out_bytes = 0usize;
    let mut last_space = false;

    for ch in text.chars() {
        let mapped = if is_control_char(ch) { ' ' } else { ch };
        if mapped == ' ' {
            if out.is_empty() || last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        let encoded_len = mapped.len_utf8();
        if out_bytes.saturating_add(encoded_len) > max_bytes {
            break;
        }
        out.push(mapped);
        out_bytes = out_bytes.saturating_add(encoded_len);
    }

    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Standard RFC 4648 base64 encoder with `=` padding.
#[must_use]
pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3).saturating_mul(4));
    let mut chunks = input.chunks_exact(3);
    for chunk in chunks.by_ref() {
        let b0 = chunk.first().copied().unwrap_or(0);
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        push_b64(&mut out, ((n >> 18) & 0x3F) as usize);
        push_b64(&mut out, ((n >> 12) & 0x3F) as usize);
        push_b64(&mut out, ((n >> 6) & 0x3F) as usize);
        push_b64(&mut out, (n & 0x3F) as usize);
    }
    let rem = chunks.remainder();
    match rem.len() {
        1 => {
            let b0 = rem.first().copied().unwrap_or(0);
            let n = u32::from(b0) << 16;
            push_b64(&mut out, ((n >> 18) & 0x3F) as usize);
            push_b64(&mut out, ((n >> 12) & 0x3F) as usize);
            out.push('=');
            out.push('=');
        }
        2 => {
            let b0 = rem.first().copied().unwrap_or(0);
            let b1 = rem.get(1).copied().unwrap_or(0);
            let n = (u32::from(b0) << 16) | (u32::from(b1) << 8);
            push_b64(&mut out, ((n >> 18) & 0x3F) as usize);
            push_b64(&mut out, ((n >> 12) & 0x3F) as usize);
            push_b64(&mut out, ((n >> 6) & 0x3F) as usize);
            out.push('=');
        }
        _ => {}
    }
    out
}

fn push_b64(out: &mut String, idx: usize) {
    if let Some(&b) = BASE64_TABLE.get(idx) {
        out.push(char::from(b));
    }
}

/// FIPS 180-4 SHA-256 returning lowercase 64-char hex.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len().saturating_add(72));
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            let base = i.saturating_mul(4);
            let b0 = block.get(base).copied().unwrap_or(0);
            let b1 = block.get(base.saturating_add(1)).copied().unwrap_or(0);
            let b2 = block.get(base.saturating_add(2)).copied().unwrap_or(0);
            let b3 = block.get(base.saturating_add(3)).copied().unwrap_or(0);
            *slot = u32::from_be_bytes([b0, b1, b2, b3]);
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

        let [h0, h1, h2, h3, h4, h5, h6, h7] = h;
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h0, h1, h2, h3, h4, h5, h6, h7);

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let ki = K.get(i).copied().unwrap_or(0);
            let wi = w.get(i).copied().unwrap_or(0);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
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

        h = [
            h0.wrapping_add(a),
            h1.wrapping_add(b),
            h2.wrapping_add(c),
            h3.wrapping_add(d),
            h4.wrapping_add(e),
            h5.wrapping_add(f),
            h6.wrapping_add(g),
            h7.wrapping_add(hh),
        ];
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        for shift in [28, 24, 20, 16, 12, 8, 4, 0] {
            let nibble = ((word >> shift) & 0xF) as u8;
            let ch = match nibble {
                0..=9 => char::from(b'0'.saturating_add(nibble)),
                _ => char::from(b'a'.saturating_add(nibble.saturating_sub(10))),
            };
            hex.push(ch);
        }
    }
    hex
}

/// Format Unix epoch seconds as UTC RFC 3339 `YYYY-MM-DDTHH:MM:SSZ`.
#[must_use]
pub fn format_utc_iso8601(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Current UTC Unix timestamp in seconds.
#[must_use]
pub fn now_utc_secs() -> i64 {
    now_utc_ms() / 1_000
}

/// Current UTC Unix timestamp in milliseconds.
#[must_use]
pub fn now_utc_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

/// POSIX shell quoting matching Python `shlex.quote`.
#[must_use]
pub fn shell_quote(s: &str) -> String {
    if s.is_empty() {
        return String::from("''");
    }
    let is_safe = s.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'_' | b'@' | b'%' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'-'
            )
    });
    if is_safe {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len().saturating_add(2));
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\"'\"'");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Join arguments with POSIX shell quoting matching `shlex.join`.
#[must_use]
pub fn shell_join(args: &[String]) -> String {
    args.iter()
        .map(|a| shell_quote(a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// POSIX shell word splitter matching `shlex.split` for command templates.
pub fn shell_split(input: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            continue;
        }
        if in_double {
            match ch {
                '"' => in_double = false,
                '\\' => {
                    if let Some(&next) = chars.peek() {
                        if matches!(next, '"' | '\\' | '$' | '`' | '\n') {
                            chars.next();
                            if next != '\n' {
                                current.push(next);
                            }
                        } else {
                            current.push('\\');
                        }
                    } else {
                        return Err(String::from("No escaped character"));
                    }
                }
                _ => current.push(ch),
            }
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                in_token = true;
            }
            '"' => {
                in_double = true;
                in_token = true;
            }
            '\\' => {
                let Some(next) = chars.next() else {
                    return Err(String::from("No escaped character"));
                };
                if next != '\n' {
                    current.push(next);
                    in_token = true;
                }
            }
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            _ => {
                current.push(ch);
                in_token = true;
            }
        }
    }

    if in_single || in_double {
        return Err(String::from("No closing quotation"));
    }
    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

/// Expand a leading `~` or `~/` using `$HOME`.
#[must_use]
pub fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        if let Ok(home) = env::var("HOME") {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = raw.strip_prefix("~/")
        && let Ok(home) = env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(raw)
}

/// Locate an executable by name or path on `$PATH` (matching `shutil.which`).
#[must_use]
pub fn which_on_path(bin: &str) -> Option<PathBuf> {
    if bin.is_empty() {
        return None;
    }
    let candidate = Path::new(bin);
    if bin.contains('/') {
        return is_executable_file(candidate).then(|| candidate.to_path_buf());
    }
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let full = dir.join(bin);
        if is_executable_file(&full) {
            return Some(full);
        }
    }
    None
}

/// Returns `true` if `path` is an existing regular file.
#[must_use]
pub fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Resolve the local system hostname without unsafe code.
#[must_use]
pub fn local_hostname() -> String {
    if let Ok(text) = fs::read_to_string("/proc/sys/kernel/hostname") {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(text) = fs::read_to_string("/etc/hostname") {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(host) = env::var("HOSTNAME") {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(out) = Command::new("hostname").output()
        && out.status.success()
    {
        let trimmed = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    String::from("localhost")
}

/// Returns `true` if the current process effective UID is 0 (root), without unsafe code.
#[must_use]
pub fn is_effective_root() -> bool {
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                let mut parts = rest.split_whitespace();
                let _real = parts.next();
                if let Some(effective) = parts.next() {
                    return effective == "0";
                }
            }
        }
    }
    env::var("USER").is_ok_and(|u| u == "root")
}

/// Best-effort canonicalize that preserves the original path when it does not exist.
#[must_use]
pub fn resolve_path_lossy(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Last-resort coordinator base URL when no explicit flag, `KILN2_URL`, `KILN_URL`,
/// `KILN_FLEET_SERVER`, `KILN_FLEET_URL`, or fabric `hosts.toml` is configured.
pub const FALLBACK_KILN_COORDINATOR_URL: &str = "http://127.0.0.1:8096";
/// Maximum allowed byte size for coordinator discovery files (`hosts.toml`,
/// `/etc/kiln/coordinator-url`).
pub const MAX_COORDINATOR_CONFIG_BYTES: usize = 65_536;
const SYSTEM_COORDINATOR_URL_PATH: &str = "/etc/kiln/coordinator-url";

/// Read a bounded regular config file without following symlinks or reading
/// unbounded data from special files.
#[must_use]
pub fn read_bounded_regular_config(path: &Path, max_bytes: usize) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let cap = u64::try_from(max_bytes).ok()?.saturating_add(1);
    let mut buf = Vec::new();
    file.take(cap).read_to_end(&mut buf).ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn is_valid_http_authority(authority: &str) -> bool {
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, tail)) = rest.split_once(']') else {
            return false;
        };
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return false;
        }
        if tail.is_empty() {
            return true;
        }
        let Some(port_str) = tail.strip_prefix(':') else {
            return false;
        };
        return !port_str.is_empty()
            && port_str.bytes().all(|b| b.is_ascii_digit())
            && port_str.parse::<u16>().is_ok_and(|p| p > 0);
    }
    let (host, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return false;
    }
    if let Some(port_str) = port_opt {
        return !port_str.is_empty()
            && port_str.bytes().all(|b| b.is_ascii_digit())
            && port_str.parse::<u16>().is_ok_and(|p| p > 0);
    }
    true
}

fn is_http_url(candidate: &str) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return false;
    }
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"));
    let Some(rest) = rest else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    is_valid_http_authority(authority)
}

/// Normalize a Kiln base URL or endpoint URL to end with `suffix` (e.g. `"/v1/claims"`).
#[must_use]
pub fn normalize_kiln_endpoint_url(raw: &str, suffix: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.ends_with(suffix) {
        trimmed.to_owned()
    } else {
        format!("{trimmed}{suffix}")
    }
}

/// Extract the default Kiln coordinator URL from `~/.config/kiln/hosts.toml`.
///
/// Selects `[hosts.<default_host>].url` when `default_host` is declared, or the
/// first valid HTTP(S) `[hosts.*].url` entry otherwise.
#[must_use]
pub fn parse_hosts_toml_default_url(contents: &str) -> Option<String> {
    let mut default_host: Option<String> = None;
    let mut current_host: Option<String> = None;
    let mut first_url: Option<String> = None;
    let mut host_urls: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();

    for raw_line in contents.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let section = section.trim();
            current_host = section
                .strip_prefix("hosts.")
                .map(|name| name.trim().trim_matches('"').trim_matches('\'').to_owned());
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim().trim_matches('"').trim_matches('\'').trim();
        if current_host.is_none() && key == "default_host" && !val.is_empty() {
            default_host = Some(val.to_owned());
        } else if let Some(ref host_name) = current_host
            && key == "url"
            && is_http_url(val)
        {
            let clean = val.trim_end_matches('/').to_owned();
            if first_url.is_none() {
                first_url = Some(clean.clone());
            }
            host_urls.insert(host_name.clone(), clean);
        }
    }

    if let Some(ref preferred) = default_host
        && let Some(url) = host_urls.get(preferred)
    {
        return Some(url.clone());
    }
    first_url
}

fn is_retired_local_kiln_fleet_url(candidate: &str) -> bool {
    let trimmed = candidate.trim().trim_end_matches('/');
    matches!(
        trimmed,
        "http://127.0.0.1:8095" | "http://localhost:8095" | "http://[::1]:8095"
    )
}

/// Resolve the Kiln coordinator base URL with injectable environment and file
/// readers (for deterministic testing).
///
/// Precedence:
/// 1. Explicit CLI flag
/// 2. `KILN2_URL`
/// 3. `KILN_URL`
/// 4. `KILN_FLEET_SERVER` / `KILN_FLEET_URL` (ignoring retired local `:8095` legacy default)
/// 5. Fabric discovery (`$XDG_CONFIG_HOME/kiln/hosts.toml`, `$HOME/.config/kiln/hosts.toml`,
///    or `/etc/kiln/coordinator-url`)
/// 6. Last-resort fallback `http://127.0.0.1:8096`
#[must_use]
pub fn resolve_kiln_coordinator_url_with<F, R>(
    cli_override: Option<&str>,
    get_env: F,
    read_file: R,
) -> String
where
    F: Fn(&str) -> Option<String>,
    R: Fn(&Path) -> Option<String>,
{
    if let Some(raw) = cli_override.filter(|v| is_http_url(v)) {
        return raw.trim().trim_end_matches('/').to_owned();
    }
    for var_name in ["KILN2_URL", "KILN_URL"] {
        if let Some(val) = get_env(var_name)
            && is_http_url(&val)
        {
            return val.trim().trim_end_matches('/').to_owned();
        }
    }
    for var_name in ["KILN_FLEET_SERVER", "KILN_FLEET_URL"] {
        if let Some(val) = get_env(var_name)
            && is_http_url(&val)
            && !is_retired_local_kiln_fleet_url(&val)
        {
            return val.trim().trim_end_matches('/').to_owned();
        }
    }
    if let Some(xdg) = get_env("XDG_CONFIG_HOME").filter(|v| !v.trim().is_empty()) {
        let path = Path::new(xdg.trim()).join("kiln").join("hosts.toml");
        if let Some(text) = read_file(&path)
            && let Some(url) = parse_hosts_toml_default_url(&text)
        {
            return url;
        }
    }
    if let Some(home) = get_env("HOME").filter(|v| !v.trim().is_empty()) {
        let path = Path::new(home.trim())
            .join(".config")
            .join("kiln")
            .join("hosts.toml");
        if let Some(text) = read_file(&path)
            && let Some(url) = parse_hosts_toml_default_url(&text)
        {
            return url;
        }
    }
    if let Some(text) = read_file(Path::new(SYSTEM_COORDINATOR_URL_PATH)) {
        let trimmed = text.trim();
        if is_http_url(trimmed) {
            return trimmed.trim_end_matches('/').to_owned();
        }
    }
    FALLBACK_KILN_COORDINATOR_URL.to_owned()
}

/// Resolve the Kiln `/v1/claims` endpoint URL with injectable env and file readers.
///
/// Precedence:
/// 1. Explicit CLI flag (`--claims-url`)
/// 2. `KILN_CLAIMS_URL`
/// 3. `KILN2_URL` / `KILN_URL` / non-retired `KILN_FLEET_*` / fabric discovery + `/v1/claims`
/// 4. Last-resort fallback `http://127.0.0.1:8096/v1/claims`
#[must_use]
pub fn resolve_kiln_claims_url_with<F, R>(
    cli_override: Option<&str>,
    get_env: F,
    read_file: R,
) -> String
where
    F: Fn(&str) -> Option<String>,
    R: Fn(&Path) -> Option<String>,
{
    if let Some(raw) = cli_override.filter(|v| is_http_url(v)) {
        return normalize_kiln_endpoint_url(raw, "/v1/claims");
    }
    if let Some(raw) = get_env("KILN_CLAIMS_URL")
        && is_http_url(&raw)
    {
        return normalize_kiln_endpoint_url(&raw, "/v1/claims");
    }
    let base = resolve_kiln_coordinator_url_with(None, get_env, read_file);
    normalize_kiln_endpoint_url(&base, "/v1/claims")
}

/// Advance `idx` and return the required value for CLI `flag`.
///
/// # Errors
/// Returns a usage error string if `flag` has no following argument.
pub fn next_flag_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx = idx.saturating_add(1);
    args.get(*idx)
        .cloned()
        .ok_or_else(|| format!("flag '{flag}' requires a value"))
}

fn live_env_var(key: &str) -> Option<String> {
    env::var(key).ok()
}

fn live_coordinator_config(path: &Path) -> Option<String> {
    read_bounded_regular_config(path, MAX_COORDINATOR_CONFIG_BYTES)
}

/// Resolve the Kiln coordinator base URL from live environment and fabric files.
#[must_use]
pub fn resolve_kiln_coordinator_url(cli_override: Option<&str>) -> String {
    resolve_kiln_coordinator_url_with(cli_override, live_env_var, live_coordinator_config)
}

/// Resolve the Kiln `/v1/claims` URL from live environment and fabric files.
#[must_use]
pub fn resolve_kiln_claims_url(cli_override: Option<&str>) -> String {
    resolve_kiln_claims_url_with(cli_override, live_env_var, live_coordinator_config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinator_url_discovery_respects_kiln_url_and_hosts_toml_avoiding_localhost_8095() {
        let env_map = std::collections::BTreeMap::from([(
            "KILN_URL",
            "http://100.110.43.11:8095/".to_owned(),
        )]);
        assert_eq!(
            resolve_kiln_claims_url_with(None, |k| env_map.get(k).cloned(), |_| None,),
            "http://100.110.43.11:8095/v1/claims"
        );

        // Fabric discovery via ~/.config/kiln/hosts.toml when env vars are unset.
        let hosts_toml = r#"
default_host = "aspen-leader"

[hosts.aspen-leader]
url = "http://100.110.43.11:8095"
"#;
        let home_env = std::collections::BTreeMap::from([("HOME", "/home/brittonr".to_owned())]);
        assert_eq!(
            resolve_kiln_claims_url_with(
                None,
                |k| home_env.get(k).cloned(),
                |p| {
                    if p == Path::new("/home/brittonr/.config/kiln/hosts.toml") {
                        Some(hosts_toml.to_owned())
                    } else {
                        None
                    }
                },
            ),
            "http://100.110.43.11:8095/v1/claims"
        );

        // Explicit CLI flag still wins over KILN_URL and hosts.toml.
        assert_eq!(
            resolve_kiln_claims_url_with(
                Some("http://100.110.43.99:9000"),
                |k| env_map.get(k).cloned(),
                |_| Some(hosts_toml.to_owned()),
            ),
            "http://100.110.43.99:9000/v1/claims"
        );

        // Default fallback targets live kiln2 on :8096 even if stale KILN_FLEET_SERVER=:8095 is set.
        assert_eq!(FALLBACK_KILN_COORDINATOR_URL, "http://127.0.0.1:8096");
        assert_eq!(
            resolve_kiln_claims_url_with(None, |_| None, |_| None),
            "http://127.0.0.1:8096/v1/claims"
        );
        let stale_fleet = std::collections::BTreeMap::from([(
            "KILN_FLEET_SERVER",
            "http://127.0.0.1:8095".to_owned(),
        )]);
        assert_eq!(
            resolve_kiln_claims_url_with(None, |k| stale_fleet.get(k).cloned(), |_| None),
            "http://127.0.0.1:8096/v1/claims"
        );
    }

    #[test]
    fn http_url_validator_rejects_malformed_control_whitespace_and_non_http_schemes() {
        for valid in [
            "http://100.110.43.11:8095",
            "https://kiln.blr.dev",
            "https://kiln.blr.dev/v1/claims",
            "http://[::1]:8095",
            "http://[::1]:8095/v1/claims",
            "  http://britton-desktop.tail.ts.net:8095/  ",
        ] {
            assert!(is_http_url(valid), "expected valid HTTP(S) URL: {valid:?}");
        }

        for invalid in [
            "",
            "   ",
            "http://",
            "https:///",
            "http:///",
            "http://:8095",
            "http://127.0.0.1:0",
            "http://127.0.0.1:99999",
            "http://host with space:8095",
            "http://127.0.0.1:8095\r\nX-Injected: 1",
            "http://127.0.0.1:8095\nfoo",
            "http://user@127.0.0.1:8095",
            "http://[::1",
            "http://[]:8095",
            "ftp://100.110.43.11:8095",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(
                !is_http_url(invalid),
                "expected invalid URL to be rejected: {invalid:?}"
            );
        }

        // Malformed KILN_URL is ignored so fabric discovery / fallback still works safely.
        let bad_env = std::collections::BTreeMap::from([("KILN_URL", "http:///".to_owned())]);
        assert_eq!(
            resolve_kiln_coordinator_url_with(None, |k| bad_env.get(k).cloned(), |_| None),
            FALLBACK_KILN_COORDINATOR_URL
        );
    }

    #[test]
    fn read_bounded_regular_config_rejects_oversized_directories_and_symlinks() -> Result<(), String>
    {
        let dir =
            crate::ops_tools::common::test_helpers::ScopedTempDir::new("common", "bounded-cfg")?;
        let good = dir.join("hosts.toml");
        fs::write(&good, "default_host = \"a\"\n").map_err(|e| format!("write good: {e}"))?;
        assert_eq!(
            read_bounded_regular_config(&good, 64).as_deref(),
            Some("default_host = \"a\"\n")
        );

        let oversized = dir.join("oversized.toml");
        fs::write(&oversized, vec![b'a'; 65]).map_err(|e| format!("write oversized: {e}"))?;
        assert_eq!(read_bounded_regular_config(&oversized, 64), None);

        // Directories must be rejected.
        assert_eq!(read_bounded_regular_config(&dir, 64), None);

        // Symlinks must be rejected without following them.
        #[cfg(unix)]
        {
            let link = dir.join("hosts-link.toml");
            std::os::unix::fs::symlink(&good, &link).map_err(|e| format!("create symlink: {e}"))?;
            assert_eq!(read_bounded_regular_config(&link, 64), None);
        }
        Ok(())
    }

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
    fn base64_matches_rfc_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn utc_iso8601_formats_known_timestamps() {
        assert_eq!(format_utc_iso8601(0), "1970-01-01T00:00:00Z");
        // 2026-12-05T18:48:35Z
        assert_eq!(format_utc_iso8601(1_796_496_515), "2026-12-05T18:48:35Z");
    }

    #[test]
    fn shell_quote_and_split_round_trip() -> Result<(), String> {
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("simple-arg_1"), "simple-arg_1");
        assert_eq!(shell_quote("<TARGET>"), "'<TARGET>'");
        assert_eq!(shell_quote("a'b"), "'a'\"'\"'b'");

        let split = shell_split("kiln-microvm-gate --host '{host}' --msg \"a b\"")?;
        assert_eq!(
            split,
            vec!["kiln-microvm-gate", "--host", "{host}", "--msg", "a b"]
        );
        assert!(shell_split("unterminated 'quote").is_err());
        Ok(())
    }

    #[test]
    fn sanitize_single_line_collapses_controls_and_caps_bytes() {
        assert_eq!(
            sanitize_single_line("  hello\n\tworld\x1b[0m  ", 64),
            "hello world [0m"
        );
        assert_eq!(sanitize_single_line("abcdef", 4), "abcd");
    }
}

#[cfg(test)]
pub(super) mod test_helpers {
    use std::env;
    use std::fs;
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

    static NEXT_TEST_TMP: AtomicUsize = AtomicUsize::new(1);

    pub(crate) struct ScopedTempDir {
        pub(crate) path: PathBuf,
    }

    impl ScopedTempDir {
        pub(crate) fn new(suite: &str, tag: &str) -> Result<Self, String> {
            let id = NEXT_TEST_TMP.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!("{suite}-{tag}-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).map_err(|e| format!("create temp dir: {e}"))?;
            Ok(Self { path })
        }
    }

    impl std::ops::Deref for ScopedTempDir {
        type Target = std::path::Path;
        fn deref(&self) -> &Self::Target {
            self.path.as_path()
        }
    }

    impl Drop for ScopedTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    pub(crate) struct MockTcpServer {
        pub(crate) addr: SocketAddr,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl MockTcpServer {
        pub(crate) fn start(
            poll_ms: u64,
            mut on_conn: impl FnMut(&mut TcpStream) + Send + 'static,
        ) -> Result<Self, String> {
            let listener =
                TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind mock server: {e}"))?;
            let addr = listener
                .local_addr()
                .map_err(|e| format!("local_addr: {e}"))?;
            listener
                .set_nonblocking(true)
                .map_err(|e| format!("nonblocking: {e}"))?;
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let handle = thread::spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            on_conn(&mut stream);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(poll_ms));
                        }
                        Err(_) => break,
                    }
                }
            });
            Ok(Self {
                addr,
                stop,
                handle: Some(handle),
            })
        }
    }

    impl Drop for MockTcpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }
}
