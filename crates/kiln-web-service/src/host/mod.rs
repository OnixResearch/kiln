//! Composition-root host capabilities (`Clock`, `ProcessEnv`, `Entropy`) injected once at process
//! startup so library modules never read ambient wall clocks, environment variables, or OS entropy.

mod handles;

pub use self::handles::{Caps, Clock, Entropy, ProcessEnv};

const FALLBACK_EPOCH_START_MS: u64 = 1_700_000_000_000;

static INSTALLED: std::sync::OnceLock<Caps> = std::sync::OnceLock::new();
static FALLBACK_WALL: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(FALLBACK_EPOCH_START_MS);
static FALLBACK_MONO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static FALLBACK_ENTROPY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn install(caps: Caps) {
    let _is_installed = INSTALLED.set(caps).is_ok();
}

#[must_use]
pub fn clock() -> Clock {
    match INSTALLED.get() {
        Some(caps) => caps.clock.clone(),
        None => Clock::from_fns(fallback_wall_ms, fallback_mono_ms),
    }
}

#[must_use]
pub fn env() -> ProcessEnv {
    match INSTALLED.get() {
        Some(caps) => caps.env.clone(),
        None => ProcessEnv::from_fns(fallback_var_os, fallback_current_dir),
    }
}

#[must_use]
pub fn entropy() -> Entropy {
    match INSTALLED.get() {
        Some(caps) => caps.entropy.clone(),
        None => Entropy::from_fn(fallback_fill_random),
    }
}

#[must_use]
pub fn wall_ms() -> u64 {
    clock().wall_ms()
}

#[must_use]
pub fn mono_ms() -> u64 {
    clock().mono_ms()
}

#[must_use]
pub fn env_var_os(key: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    env().var_os(key)
}

#[must_use]
pub fn env_var(key: &str) -> Option<String> {
    env().var(key)
}

pub fn current_dir() -> std::io::Result<std::path::PathBuf> {
    env().current_dir()
}

pub fn fill_random(buf: &mut [u8]) -> Result<(), String> {
    entropy().fill(buf)
}

fn fallback_wall_ms() -> u64 {
    FALLBACK_WALL.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn fallback_mono_ms() -> u64 {
    FALLBACK_MONO.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn fallback_var_os(_key: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    None
}

fn fallback_current_dir() -> std::io::Result<std::path::PathBuf> {
    Ok(std::path::PathBuf::from("."))
}

fn fallback_fill_random(buf: &mut [u8]) -> Result<(), String> {
    handles::fill_blake3_stream(&FALLBACK_ENTROPY, buf);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_fallback_env_and_cwd_are_hermetic() {
        for key in ["PATH", "HOME", "KILN_WORKSPACE_ROOT", "CARGO_MANIFEST_DIR"] {
            assert_eq!(
                fallback_var_os(std::ffi::OsStr::new(key)),
                None,
                "fallback_var_os({key}) must never leak build-host environment"
            );
            if INSTALLED.get().is_none() {
                assert_eq!(
                    env_var(key),
                    None,
                    "uninstalled host::env_var({key}) must remain hermetic"
                );
            }
        }
        let cwd = fallback_current_dir();
        assert_eq!(
            cwd.as_ref().ok().map(std::path::PathBuf::as_path),
            Some(std::path::Path::new("."))
        );
        if let Ok(path) = cwd {
            let rendered = path.to_string_lossy();
            assert!(!rendered.contains("/nix/store/"));
            assert!(!rendered.contains("/mantle/store/"));
            assert!(!rendered.contains("/home/"));
            assert!(!rendered.contains("/Users/"));
        }
    }

    #[test]
    fn kiln_web_service_has_no_build_script_baking_host_paths() {
        let build_rs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs");
        if let Ok(source) = std::fs::read_to_string(&build_rs) {
            assert!(
                !source.contains("KILN_WORKSPACE_ROOT"),
                "build.rs must not bake KILN_WORKSPACE_ROOT into release binaries"
            );
            assert!(
                !source.contains("CARGO_MANIFEST_DIR"),
                "build.rs must not bake CARGO_MANIFEST_DIR into release binaries"
            );
        }
    }
}
