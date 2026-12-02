//! `kiln-fleet` command line composition root.

static MONOTONIC_ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

#[allow(
    unknown_lints,
    ambient_env,
    ambient_clock,
    ambient_random,
    reason = "the binary composition root captures process env and injects system clock and entropy handles once"
)]
fn main() {
    if MONOTONIC_ORIGIN.set(std::time::Instant::now()).is_err() {
        // Monotonic origin already initialized.
    }
    let now_epoch_ms: fn() -> u64 = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| {
                duration
                    .as_secs()
                    .saturating_mul(1_000)
                    .saturating_add(u64::from(duration.subsec_millis()))
            })
    };
    let now_monotonic_ms: fn() -> u64 = || {
        MONOTONIC_ORIGIN.get().map_or(0, |origin| {
            let elapsed = origin.elapsed();
            elapsed
                .as_secs()
                .saturating_mul(1_000)
                .saturating_add(u64::from(elapsed.subsec_millis()))
        })
    };
    let fill_random: fn(&mut [u8]) -> Result<(), String> =
        |dest| getrandom::fill(dest).map_err(|error| error.to_string());
    let env: std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString> =
        std::env::vars_os().collect();
    kiln_fleet::runtime::install_host_context(kiln_fleet::runtime::HostContext::new(
        now_epoch_ms,
        now_monotonic_ms,
        fill_random,
        env,
    ));
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(kiln_fleet::cli::main_with(&arguments));
}
