//! Injected host capabilities (wall/monotonic clock, CSPRNG entropy, and
//! process environment snapshot) plus explicit serde default constructors.
//!
//! The `kiln-fleet` binary composition root (`src/main.rs`) installs live OS
//! handles once at startup via [`install_host_context`]. Library code and
//! tests read time, randomness, and environment exclusively through this module.

static HOST_CONTEXT: std::sync::OnceLock<HostContext> = std::sync::OnceLock::new();
static FALLBACK_EPOCH_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1_770_000_000_000);
static FALLBACK_MONOTONIC_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static FALLBACK_ENTROPY_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

/// Live OS capabilities injected once by the binary composition root.
#[derive(Clone)]
pub struct HostContext {
    now_epoch_ms: fn() -> u64,
    now_monotonic_ms: fn() -> u64,
    fill_random: fn(&mut [u8]) -> Result<(), String>,
    env: std::sync::Arc<std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>>,
}

impl std::fmt::Debug for HostContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostContext")
            .field("env_len", &self.env.len())
            .finish()
    }
}

impl HostContext {
    /// Constructs a host context from explicit capability callbacks and env snapshot.
    pub fn new(
        now_epoch_ms: fn() -> u64,
        now_monotonic_ms: fn() -> u64,
        fill_random: fn(&mut [u8]) -> Result<(), String>,
        env: std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
    ) -> Self {
        Self {
            now_epoch_ms,
            now_monotonic_ms,
            fill_random,
            env: std::sync::Arc::new(env),
        }
    }
}

/// Installs the process-wide host context from the binary composition root.
pub fn install_host_context(context: HostContext) {
    if HOST_CONTEXT.set(context).is_err() {
        // Already installed; keep the original composition-root handles.
    }
}

/// Returns current wall-clock Unix epoch milliseconds.
pub fn now_epoch_ms() -> u64 {
    if let Some(context) = HOST_CONTEXT.get() {
        return (context.now_epoch_ms)();
    }
    FALLBACK_EPOCH_MS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Returns a monotonically non-decreasing millisecond timestamp.
pub fn now_monotonic_ms() -> u64 {
    if let Some(context) = HOST_CONTEXT.get() {
        return (context.now_monotonic_ms)();
    }
    FALLBACK_MONOTONIC_MS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Fills `dest` with CSPRNG bytes in production, or deterministic BLAKE3 bytes in tests.
pub fn fill_random(dest: &mut [u8]) -> Result<(), String> {
    if let Some(context) = HOST_CONTEXT.get() {
        return (context.fill_random)(dest);
    }
    for chunk in dest.chunks_mut(blake3::OUT_LEN) {
        let counter = FALLBACK_ENTROPY_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let hash = blake3::hash(&counter.to_le_bytes());
        if let Some(src_slice) = hash.as_bytes().get(..chunk.len()) {
            chunk.copy_from_slice(src_slice);
        }
    }
    Ok(())
}

/// Reads an environment variable as UTF-8 from the captured process environment.
pub fn env_var(key: &str) -> Option<String> {
    env_var_os(key).and_then(|value| value.into_string().ok())
}

/// Hermetic fallback `PATH` used only when `HOST_CONTEXT` has not been installed.
/// Never captures the build host's compile-time `PATH` (`option_env!("PATH")`),
/// which would leak `/nix/store/*` toolchain paths and user home directories into
/// release binary `.rodata` and poison runtime closure scans.
const HERMETIC_FALLBACK_PATH: &str = "/run/current-system/sw/bin:/usr/bin:/bin";

/// Reads an environment variable as `OsString` from the captured process environment.
pub fn env_var_os(key: &str) -> Option<std::ffi::OsString> {
    if let Some(context) = HOST_CONTEXT.get() {
        return context.env.get(std::ffi::OsStr::new(key)).cloned();
    }
    if key == "PATH" {
        return Some(std::ffi::OsString::from(HERMETIC_FALLBACK_PATH));
    }
    None
}

/// Explicit serde default returning `false`.
pub const fn default_false() -> bool {
    false
}

/// Explicit serde default returning `true`.
pub const fn default_true() -> bool {
    true
}

/// Explicit serde default returning `0u16`.
pub const fn default_zero_u16() -> u16 {
    0
}

/// Explicit serde default returning `0u32`.
pub const fn default_zero_u32() -> u32 {
    0
}

/// Explicit serde default returning `0u64`.
pub const fn default_zero_u64() -> u64 {
    0
}

/// Explicit serde default returning `None`.
pub const fn default_none<T>() -> Option<T> {
    None
}

/// Explicit serde default returning an empty `String`.
pub const fn default_empty_string() -> String {
    String::new()
}

/// Explicit serde default returning an empty `Vec`.
pub const fn default_empty_vec<T>() -> Vec<T> {
    Vec::new()
}

/// Explicit serde default returning an empty `BTreeMap`.
pub const fn default_empty_map<K, V>() -> std::collections::BTreeMap<K, V> {
    std::collections::BTreeMap::new()
}

/// Explicit serde default returning an empty `BTreeSet`.
pub const fn default_empty_set<T>() -> std::collections::BTreeSet<T> {
    std::collections::BTreeSet::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    const FORBIDDEN_PROD_COMPILE_ENV_KEYS: &[&str] =
        &["PATH", "HOME", "CARGO_MANIFEST_DIR", "KILN_WORKSPACE_ROOT"];

    const FORBIDDEN_BUILD_RS_PATTERNS: &[&str] = &[
        "KILN_WORKSPACE_ROOT",
        "CARGO_MANIFEST_DIR",
        "cargo:rustc-env=PATH=",
        "cargo:rustc-env=HOME=",
        "/home/",
        "/nix/store/",
        "/mantle/store/",
    ];

    fn is_test_only_src_path(path: &Path) -> bool {
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && (name == "tests.rs" || name.ends_with("_tests.rs"))
        {
            return true;
        }
        path.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|part| part == "tests" || part == "suite")
        })
    }

    fn scan_production_source_for_host_path_leaks(source: &str) -> Vec<(usize, String)> {
        let mut findings = Vec::new();
        let mut pending_cfg_test = false;
        let mut cfg_test_brace_depth: usize = 0;

        for (idx, raw_line) in source.lines().enumerate() {
            let line_no = idx.saturating_add(1);
            let trimmed = raw_line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            if cfg_test_brace_depth > 0 {
                for ch in trimmed.chars() {
                    if ch == '{' {
                        cfg_test_brace_depth = cfg_test_brace_depth.saturating_add(1);
                    } else if ch == '}' {
                        cfg_test_brace_depth = cfg_test_brace_depth.saturating_sub(1);
                    }
                }
                continue;
            }
            if pending_cfg_test {
                if trimmed.is_empty() || trimmed.starts_with("#[") {
                    continue;
                }
                let opens = trimmed.chars().filter(|&c| c == '{').count();
                let closes = trimmed.chars().filter(|&c| c == '}').count();
                if opens > 0 {
                    cfg_test_brace_depth = opens.saturating_sub(closes);
                    pending_cfg_test = false;
                    continue;
                }
                if trimmed.ends_with(';') {
                    pending_cfg_test = false;
                    continue;
                }
                continue;
            }
            if trimmed.starts_with("#[cfg(test)]") || trimmed.starts_with("#[cfg(all(test,") {
                pending_cfg_test = true;
                continue;
            }
            let code_part = trimmed.split("//").next().unwrap_or(trimmed);
            for &key in FORBIDDEN_PROD_COMPILE_ENV_KEYS {
                let opt_pat = format!("option_env!(\"{key}\")");
                let env_pat = format!("env!(\"{key}\")");
                if code_part.contains(&opt_pat) {
                    findings.push((line_no, opt_pat));
                } else if code_part.contains(&env_pat) {
                    findings.push((line_no, env_pat));
                }
            }
        }
        findings
    }

    fn scan_build_rs_for_host_path_leaks(source: &str) -> Vec<(usize, &'static str)> {
        let mut findings = Vec::new();
        let has_rustc_env = source.contains("cargo:rustc-env=");
        if !has_rustc_env {
            return findings;
        }
        for (idx, raw_line) in source.lines().enumerate() {
            let line_no = idx.saturating_add(1);
            let trimmed = raw_line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            let code_part = trimmed.split("//").next().unwrap_or(trimmed);
            for &pattern in FORBIDDEN_BUILD_RS_PATTERNS {
                if code_part.contains(pattern) {
                    findings.push((line_no, pattern));
                }
            }
        }
        findings
    }

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
        let entries = std::fs::read_dir(dir)
            .map_err(|err| format!("failed to read {}: {err}", dir.display()))?;
        for entry in entries {
            let entry = entry
                .map_err(|err| format!("failed to read dir entry {}: {err}", dir.display()))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                collect_rs_files(&path, out)?;
            } else if file_type.is_file()
                && path.extension().and_then(|ext| ext.to_str()) == Some("rs")
            {
                out.push(path);
            }
        }
        Ok(())
    }

    #[test]
    fn env_var_os_path_fallback_is_hermetic() {
        assert!(!HERMETIC_FALLBACK_PATH.contains("/nix/store/"));
        assert!(!HERMETIC_FALLBACK_PATH.contains("/mantle/store/"));
        assert!(!HERMETIC_FALLBACK_PATH.contains("/home/"));
        assert!(!HERMETIC_FALLBACK_PATH.contains("/Users/"));
        if HOST_CONTEXT.get().is_none() {
            let value = env_var_os("PATH").and_then(|os| os.into_string().ok());
            assert_eq!(value.as_deref(), Some(HERMETIC_FALLBACK_PATH));
            for key in ["HOME", "KILN_WORKSPACE_ROOT", "CARGO_MANIFEST_DIR"] {
                assert_eq!(
                    env_var_os(key),
                    None,
                    "uninstalled env_var_os({key}) must never leak host paths"
                );
            }
        }
    }

    #[test]
    fn hermetic_source_scanner_detects_compile_time_host_path_leaks() {
        let leaky = r#"
#[cfg(test)]
mod tests;

pub fn bad() -> Option<&'static str> {
    let _root = env!("KILN_WORKSPACE_ROOT");
    let _dir = env!("CARGO_MANIFEST_DIR");
    option_env!("PATH")
}

#[cfg(test)]
mod inline_tests {
    fn ok() -> &'static str {
        env!("CARGO_MANIFEST_DIR")
    }
}
"#;
        let findings = scan_production_source_for_host_path_leaks(leaky);
        assert_eq!(findings.len(), 3, "unexpected findings: {findings:?}");

        let leaky_build_rs = r#"
fn main() {
    let manifest = env!("CARGO_MANIFEST_DIR");
    println!("cargo:rustc-env=KILN_WORKSPACE_ROOT={manifest}");
}
"#;
        let build_findings = scan_build_rs_for_host_path_leaks(leaky_build_rs);
        assert!(
            !build_findings.is_empty(),
            "build.rs baking KILN_WORKSPACE_ROOT must be flagged"
        );
    }

    #[test]
    fn workspace_production_sources_have_no_compile_time_host_path_leaks() -> Result<(), String> {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| "cannot resolve workspace root from CARGO_MANIFEST_DIR".to_owned())?;
        let crates_dir = workspace_root.join("crates");
        let crate_entries = std::fs::read_dir(&crates_dir)
            .map_err(|err| format!("failed to read {}: {err}", crates_dir.display()))?;

        let mut violations = Vec::new();
        for entry in crate_entries {
            let entry = entry.map_err(|err| format!("failed to read crate entry: {err}"))?;
            let crate_path = entry.path();
            if !crate_path.is_dir() {
                continue;
            }
            let build_rs = crate_path.join("build.rs");
            if build_rs.is_file() {
                let source = std::fs::read_to_string(&build_rs)
                    .map_err(|err| format!("failed to read {}: {err}", build_rs.display()))?;
                for (line_no, pattern) in scan_build_rs_for_host_path_leaks(&source) {
                    violations.push(format!(
                        "{}:{line_no}: forbidden {pattern}",
                        build_rs.display()
                    ));
                }
            }
            let src_dir = crate_path.join("src");
            if !src_dir.is_dir() {
                continue;
            }
            let mut rs_files = Vec::new();
            collect_rs_files(&src_dir, &mut rs_files)?;
            for file in rs_files {
                if is_test_only_src_path(&file) {
                    continue;
                }
                let source = std::fs::read_to_string(&file)
                    .map_err(|err| format!("failed to read {}: {err}", file.display()))?;
                for (line_no, pattern) in scan_production_source_for_host_path_leaks(&source) {
                    violations.push(format!("{}:{line_no}: forbidden {pattern}", file.display()));
                }
            }
        }

        assert!(
            violations.is_empty(),
            "production compile-time host path leaks detected:\n{}",
            violations.join("\n")
        );
        Ok(())
    }
}
