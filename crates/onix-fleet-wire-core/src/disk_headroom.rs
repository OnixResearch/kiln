//! Pre-ENOSPC disk headroom evaluation shared across OnixOS and Kiln fleet gates.

use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::String;

use serde::{Deserialize, Serialize};

/// Default minimum free disk bytes required before convergence (1 GiB).
pub const DEFAULT_MIN_FREE_BYTES: u64 = 1024 * 1024 * 1024;
/// Disk usage percentage at or above which a warning is emitted.
pub const DISK_WARN_USED_PCT: u8 = 85;
/// Disk usage percentage at or above which convergence is blocked to prevent ENOSPC.
pub const DISK_CRITICAL_USED_PCT: u8 = 90;

/// Disk headroom classification returned by [`evaluate_disk_health`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskHealthStatus {
    Healthy,
    Warning,
    CriticalEnospcRisk,
}

/// Pre-ENOSPC disk headroom assessment for a host.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DiskHealthReport {
    pub status: DiskHealthStatus,
    pub disk_free_bytes: u64,
    pub disk_total_bytes: u64,
    pub used_pct: u8,
    pub min_free_bytes: u64,
    pub blocks_convergence: bool,
    pub reason: String,
}

fn critical_report(
    disk_free_bytes: u64,
    disk_total_bytes: u64,
    used_pct: u8,
    min_free_bytes: u64,
    reason: String,
) -> DiskHealthReport {
    DiskHealthReport {
        status: DiskHealthStatus::CriticalEnospcRisk,
        disk_free_bytes,
        disk_total_bytes,
        used_pct,
        min_free_bytes,
        blocks_convergence: true,
        reason,
    }
}

/// Evaluate pre-ENOSPC disk headroom fail-closed without division-by-zero or overflow.
///
/// - `disk_total_bytes == 0` OR `disk_free_bytes > disk_total_bytes` ->
///   [`DiskHealthStatus::CriticalEnospcRisk`] (`used_pct = 100`, `blocks_convergence = true`).
/// - `used_pct >= 90%` OR `disk_free_bytes < min_free_bytes` ->
///   [`DiskHealthStatus::CriticalEnospcRisk`] (`blocks_convergence = true`).
/// - `used_pct >= 85%` -> [`DiskHealthStatus::Warning`] (`blocks_convergence = false`).
/// - Otherwise -> [`DiskHealthStatus::Healthy`] (`blocks_convergence = false`).
#[must_use]
pub fn evaluate_disk_health(
    disk_free_bytes: u64,
    disk_total_bytes: u64,
    min_free_bytes: u64,
) -> DiskHealthReport {
    if disk_total_bytes == 0 {
        return critical_report(
            disk_free_bytes,
            disk_total_bytes,
            100,
            min_free_bytes,
            "disk_total_bytes is zero; blocking convergence fail-closed".to_owned(),
        );
    }

    if disk_free_bytes > disk_total_bytes {
        return critical_report(
            disk_free_bytes,
            disk_total_bytes,
            100,
            min_free_bytes,
            format!(
                "invalid disk telemetry: disk_free_bytes ({disk_free_bytes}) exceeds disk_total_bytes ({disk_total_bytes}); blocking convergence fail-closed"
            ),
        );
    }

    let used_bytes = disk_total_bytes.saturating_sub(disk_free_bytes);
    let Some(raw_pct) = u128::from(used_bytes)
        .saturating_mul(100)
        .checked_div(u128::from(disk_total_bytes))
    else {
        return critical_report(
            disk_free_bytes,
            disk_total_bytes,
            100,
            min_free_bytes,
            "disk_total_bytes is zero; blocking convergence fail-closed".to_owned(),
        );
    };
    let clamped_pct = raw_pct.min(100);
    let Ok(used_pct) = u8::try_from(clamped_pct) else {
        return critical_report(
            disk_free_bytes,
            disk_total_bytes,
            100,
            min_free_bytes,
            "disk usage percentage conversion failed; blocking convergence fail-closed".to_owned(),
        );
    };

    if used_pct >= DISK_CRITICAL_USED_PCT || disk_free_bytes < min_free_bytes {
        let reason = if used_pct >= DISK_CRITICAL_USED_PCT && disk_free_bytes < min_free_bytes {
            format!(
                "critical ENOSPC risk: disk {used_pct}% used (>= {DISK_CRITICAL_USED_PCT}%) and {disk_free_bytes}B free (< {min_free_bytes}B)"
            )
        } else if used_pct >= DISK_CRITICAL_USED_PCT {
            format!("critical ENOSPC risk: disk {used_pct}% used (>= {DISK_CRITICAL_USED_PCT}%)")
        } else {
            format!(
                "critical ENOSPC risk: {disk_free_bytes}B free is below minimum {min_free_bytes}B"
            )
        };
        return critical_report(
            disk_free_bytes,
            disk_total_bytes,
            used_pct,
            min_free_bytes,
            reason,
        );
    }

    if used_pct >= DISK_WARN_USED_PCT {
        return DiskHealthReport {
            status: DiskHealthStatus::Warning,
            disk_free_bytes,
            disk_total_bytes,
            used_pct,
            min_free_bytes,
            blocks_convergence: false,
            reason: format!(
                "disk headroom warning: {used_pct}% used (>= {DISK_WARN_USED_PCT}%), {disk_free_bytes}B free"
            ),
        };
    }

    DiskHealthReport {
        status: DiskHealthStatus::Healthy,
        disk_free_bytes,
        disk_total_bytes,
        used_pct,
        min_free_bytes,
        blocks_convergence: false,
        reason: format!("disk healthy: {used_pct}% used, {disk_free_bytes}B free"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_health_enforces_thresholds_and_fails_closed_on_invalid_metrics() {
        let gib = DEFAULT_MIN_FREE_BYTES;
        let total = 100 * gib;

        let healthy = evaluate_disk_health(16 * gib, total, gib);
        assert_eq!(healthy.status, DiskHealthStatus::Healthy);
        assert_eq!(healthy.used_pct, 84);
        assert!(!healthy.blocks_convergence);

        let warn = evaluate_disk_health(15 * gib, total, gib);
        assert_eq!(warn.status, DiskHealthStatus::Warning);
        assert_eq!(warn.used_pct, 85);
        assert!(!warn.blocks_convergence);

        let warn_hi = evaluate_disk_health(11 * gib, total, gib);
        assert_eq!(warn_hi.status, DiskHealthStatus::Warning);
        assert_eq!(warn_hi.used_pct, 89);
        assert!(!warn_hi.blocks_convergence);

        let crit_pct = evaluate_disk_health(10 * gib, total, gib);
        assert_eq!(crit_pct.status, DiskHealthStatus::CriticalEnospcRisk);
        assert_eq!(crit_pct.used_pct, 90);
        assert!(crit_pct.blocks_convergence);

        let crit_free = evaluate_disk_health(512 * 1024 * 1024, 4 * gib, gib);
        assert_eq!(crit_free.status, DiskHealthStatus::CriticalEnospcRisk);
        assert_eq!(crit_free.used_pct, 87);
        assert!(crit_free.blocks_convergence);

        let zero_total = evaluate_disk_health(0, 0, gib);
        assert_eq!(zero_total.status, DiskHealthStatus::CriticalEnospcRisk);
        assert_eq!(zero_total.used_pct, 100);
        assert!(zero_total.blocks_convergence);

        let corrupt = evaluate_disk_health(101 * gib, total, gib);
        assert_eq!(corrupt.status, DiskHealthStatus::CriticalEnospcRisk);
        assert_eq!(corrupt.used_pct, 100);
        assert!(corrupt.blocks_convergence);

        // Extreme u64::MAX values must not overflow u128 arithmetic.
        let max_healthy = evaluate_disk_health(u64::MAX / 2, u64::MAX, gib);
        assert_eq!(max_healthy.status, DiskHealthStatus::Healthy);
        assert_eq!(max_healthy.used_pct, 50);
        assert!(!max_healthy.blocks_convergence);
    }
}
