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

    #[test]
    fn env_var_os_path_fallback_is_hermetic() {
        assert!(!HERMETIC_FALLBACK_PATH.contains("/nix/store/"));
        assert!(!HERMETIC_FALLBACK_PATH.contains("/mantle/store/"));
        assert!(!HERMETIC_FALLBACK_PATH.contains("/home/"));
        if HOST_CONTEXT.get().is_none() {
            let value = env_var_os("PATH").and_then(|os| os.into_string().ok());
            assert_eq!(value.as_deref(), Some(HERMETIC_FALLBACK_PATH));
        }
    }
}
