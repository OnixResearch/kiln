mod cmd;

#[allow(
    unknown_lints,
    ambient_env,
    ambient_clock,
    ambient_random,
    reason = "the binary composition root captures process env and injects system clock and entropy handles once"
)]
fn main() {
    kiln_adapter_github::status::run_internal_resolver_if_requested();
    static BOOT: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let _is_boot_set = BOOT.set(std::time::Instant::now()).is_ok();
    kiln_web_service::host::install(kiln_web_service::host::Caps {
        clock: kiln_web_service::host::Clock::from_fns(
            || match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
                Ok(duration) => duration
                    .as_secs()
                    .saturating_mul(1000)
                    .saturating_add(u64::from(duration.subsec_millis())),
                Err(_) => 0,
            },
            || match BOOT.get() {
                Some(start) => {
                    let elapsed = start.elapsed();
                    elapsed
                        .as_secs()
                        .saturating_mul(1000)
                        .saturating_add(u64::from(elapsed.subsec_millis()))
                }
                None => 0,
            },
        ),
        env: kiln_web_service::host::ProcessEnv::from_fns(
            |key| std::env::var_os(key),
            std::env::current_dir,
        ),
        entropy: kiln_web_service::host::Entropy::from_fn(|buf| {
            getrandom::fill(buf).map_err(|_| "system entropy unavailable".to_owned())
        }),
    });

    // The streaming helper must retain non-UTF-8 reviewed command arguments.
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("stream-child")) {
        std::process::exit(kiln_web_service::worker::stream_child_main(
            std::env::args_os().skip(2),
        ));
    }
    let status = cmd::dispatch(std::env::args().skip(1));
    std::process::exit(status);
}
