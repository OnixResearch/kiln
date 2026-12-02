//! Supervised fleet claim holder (`kiln-fleet hold`).
//!
//! Acquires a fresh `attempt: None` claim via `POST /v1/claims` (requiring
//! HTTP `201` with `"outcome": "granted"`, defaulting to a short 15-minute
//! lease; same-holder `"outcome": "existing"` is refused), spawns a child
//! command with inherited stdio and environment inside its own process group,
//! renews the claim at `<= 1/3` of the lease while tracking the current fence,
//! and releases the claim when the child exits or on `SIGINT`/`SIGTERM`.

mod acquire;
mod posix;
mod supervisor;

pub const DEFAULT_HOLD_LEASE_MINUTES: u64 = 15;
pub const MIN_HOLD_LEASE_MINUTES: u64 = 1;
pub const MAX_HOLD_LEASE_MINUTES: u64 = 24 * 60;
pub const MS_PER_MINUTE: u64 = 60_000;
pub const RENEW_DIVISOR: u64 = kiln_fleet_core::renewal::RENEW_DIVISOR;
pub const POLL_INTERVAL_MS: u64 = 50;
pub const UNREACHABLE_RETRY_MS: u64 = kiln_fleet_core::renewal::UNREACHABLE_RETRY_MS;
pub const STOP_GRACE_MS: u64 = 2_000;
pub const EXIT_REFUSED: i32 = 1;
pub const EXIT_SIGINT: i32 = 130;
pub const EXIT_SIGTERM: i32 = 143;

pub use self::supervisor::{run, run_with};

/// Parameters for a supervised `kiln-fleet hold` execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoldSpec {
    pub scope: String,
    pub tool: String,
    pub session: String,
    pub purpose: String,
    pub lease_minutes: u64,
    pub command: Vec<String>,
}

/// Clock and sleeper seam so tests can exercise renewal and expiry schedules
/// deterministically without sleeping for minutes.
pub trait HoldClock {
    fn now_ms(&self) -> u64;
    fn sleep_ms(&self, ms: u64);
}

/// Wall-clock [`HoldClock`] implementation.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl HoldClock for SystemClock {
    fn now_ms(&self) -> u64 {
        crate::log::now_ms()
    }

    fn sleep_ms(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// Signal flags observed by [`run_with`].
#[derive(Clone, Debug, Default)]
pub struct HoldSignals {
    pub sigint: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub sigterm: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// RAII unregistration guard for OS signal handlers registered by [`HoldSignals::register`].
#[derive(Debug)]
pub struct SignalGuard {
    registrations: Vec<signal_hook::SigId>,
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        for id in self.registrations.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

impl HoldSignals {
    #[must_use]
    pub fn new() -> Self {
        Self {
            sigint: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sigterm: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Register OS `SIGINT` and `SIGTERM` handlers backed by atomic flags.
    ///
    /// # Errors
    /// Returns a diagnostic if signal registration fails.
    pub fn register() -> Result<(Self, SignalGuard), String> {
        let signals = Self::new();
        let mut registrations = Vec::with_capacity(2);
        for (signal, flag) in [
            (
                signal_hook::consts::SIGINT,
                std::sync::Arc::clone(&signals.sigint),
            ),
            (
                signal_hook::consts::SIGTERM,
                std::sync::Arc::clone(&signals.sigterm),
            ),
        ] {
            match signal_hook::flag::register(signal, flag) {
                Ok(id) => registrations.push(id),
                Err(error) => {
                    for id in registrations {
                        signal_hook::low_level::unregister(id);
                    }
                    return Err(format!("cannot register signal handler: {error}"));
                }
            }
        }
        Ok((signals, SignalGuard { registrations }))
    }
}
