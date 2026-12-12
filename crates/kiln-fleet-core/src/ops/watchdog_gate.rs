//! Pure `#![no_std]` `onix-watchdog` canary health-gate evaluator and live-fleet
//! host-gate model (`no_std + alloc`).
//!
//! Evaluates structured `onix-watchdog` host probes fail-closed across:
//! - systemd unit health (`systemd_units_active` + `failed_units`)
//! - `onix-creds-agent` health (`creds_agent_healthy`)
//! - `aspen-vault` unseal status (`vault_unsealed`)
//! - Tailscale reachability (`tailscale_reachable`)
//! - active generation digest verification (`generation_digest` vs `expected_generation_digest`)
//! - probe freshness (`probe_age_secs` vs `max_probe_age_secs`)
//!
//! Outcomes map deterministically into the canary rollout FSM:
//! - [`WatchdogHealthOutcome::Healthy`] -> [`WatchdogRolloutAction::AdvanceNextWave`]
//! - [`WatchdogHealthOutcome::Degraded`] -> [`WatchdogRolloutAction::HoldAndRetry`] while
//!   within retry budget (`retry_attempt < max_degraded_retries`)
//! - [`WatchdogHealthOutcome::Failed`] (or stale probe / digest mismatch / sealed vault /
//!   Tailscale unreachable / exhausted retry budget) -> [`WatchdogRolloutAction::AutoRollback`]
//!   to each wave host's `previous_generation`.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::ops::canary_rollout::{MAX_ROLLOUT_REASON_BYTES, MAX_ROLLOUT_TOKEN_BYTES};
use crate::support::{bounded_line, bounded_token};

/// Default maximum age (in seconds) of an `onix-watchdog` health probe before
/// it is rejected fail-closed as stale.
pub const DEFAULT_MAX_WATCHDOG_PROBE_AGE_SECS: u64 = 60;

/// Maximum number of failed systemd unit names accepted in one probe.
pub const MAX_WATCHDOG_FAILED_UNITS: usize = 64;

const fn default_max_watchdog_probe_age_secs() -> u64 {
    DEFAULT_MAX_WATCHDOG_PROBE_AGE_SECS
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

/// Structured `onix-watchdog` health probe captured from one canary/wave host.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchdogHealthProbe {
    pub host: String,
    pub systemd_units_active: bool,
    #[serde(default = "crate::support::vec", skip_serializing_if = "Vec::is_empty")]
    pub failed_units: Vec<String>,
    pub creds_agent_healthy: bool,
    pub vault_unsealed: bool,
    pub tailscale_reachable: bool,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub generation_digest: Option<String>,
    /// Optional per-host expected generation digest (overrides/tightens policy).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_generation_digest: Option<String>,
    pub probe_age_secs: u64,
    /// Optional per-probe staleness bound (can only tighten `policy.max_probe_age_secs`).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_probe_age_secs: Option<u64>,
    /// Zero-based degraded retry attempt counter (`0` on first observation).
    #[serde(
        default = "crate::support::zero_u32",
        skip_serializing_if = "is_zero_u32"
    )]
    pub retry_attempt: u32,
}

/// Policy bounds governing fail-closed `onix-watchdog` health-gate evaluation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchdogGatePolicy {
    #[serde(default = "default_max_watchdog_probe_age_secs")]
    pub max_probe_age_secs: u64,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_generation_digest: Option<String>,
    /// Number of transient degraded observations tolerated before auto-rollback.
    /// `0` (default) enforces strict zero-tolerance immediate rollback.
    #[serde(default = "crate::support::zero_u32")]
    pub max_degraded_retries: u32,
}

impl Default for WatchdogGatePolicy {
    fn default() -> Self {
        Self {
            max_probe_age_secs: DEFAULT_MAX_WATCHDOG_PROBE_AGE_SECS,
            expected_generation_digest: None,
            max_degraded_retries: 0,
        }
    }
}

/// Tri-state health verdict produced by [`evaluate_watchdog_health_gate`].
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WatchdogHealthOutcome {
    Healthy,
    Degraded,
    Failed,
}

/// Concrete canary rollout FSM action derived from a [`WatchdogHealthOutcome`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WatchdogRolloutAction {
    AdvanceNextWave,
    HoldAndRetry {
        next_attempt: u32,
        remaining_retries: u32,
    },
    AutoRollback,
}

/// Rich structured diagnostic explaining why a probe did not pass cleanly.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WatchdogGateFailureReason {
    InvalidProbe {
        field: String,
        detail: String,
    },
    InvalidPolicy {
        field: String,
        detail: String,
    },
    StaleProbe {
        probe_age_secs: u64,
        max_probe_age_secs: u64,
    },
    MissingGenerationDigest {
        expected: String,
    },
    GenerationDigestMismatch {
        expected: String,
        observed: String,
    },
    TailscaleUnreachable,
    VaultSealed,
    CredsAgentUnhealthy,
    SystemdUnitsInactive,
    FailedSystemdUnits {
        units: Vec<String>,
    },
    DegradedRetryBudgetExhausted {
        attempt: u32,
        max_retries: u32,
    },
}

impl fmt::Display for WatchdogGateFailureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidProbe { field, detail } => {
                write!(f, "invalid watchdog probe `{field}`: {detail}")
            }
            Self::InvalidPolicy { field, detail } => {
                write!(f, "invalid watchdog policy `{field}`: {detail}")
            }
            Self::StaleProbe {
                probe_age_secs,
                max_probe_age_secs,
            } => write!(
                f,
                "stale watchdog probe ({probe_age_secs}s > max {max_probe_age_secs}s)"
            ),
            Self::MissingGenerationDigest { expected } => {
                write!(f, "missing generation_digest (expected `{expected}`)")
            }
            Self::GenerationDigestMismatch { expected, observed } => write!(
                f,
                "generation_digest mismatch (expected `{expected}`, observed `{observed}`)"
            ),
            Self::TailscaleUnreachable => f.write_str("tailscale unreachable"),
            Self::VaultSealed => f.write_str("aspen-vault sealed"),
            Self::CredsAgentUnhealthy => f.write_str("onix-creds-agent unhealthy"),
            Self::SystemdUnitsInactive => f.write_str("systemd units not all active"),
            Self::FailedSystemdUnits { units } => {
                write!(f, "failed systemd units: {}", units.join(", "))
            }
            Self::DegradedRetryBudgetExhausted {
                attempt,
                max_retries,
            } => write!(
                f,
                "degraded retry budget exhausted (attempt {attempt} >= limit {max_retries})"
            ),
        }
    }
}

/// Complete deterministic output of [`evaluate_watchdog_health_gate`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchdogGateEvaluation {
    pub host: String,
    pub outcome: WatchdogHealthOutcome,
    pub action: WatchdogRolloutAction,
    #[serde(default = "crate::support::vec", skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<WatchdogGateFailureReason>,
    pub summary: String,
}

/// Live Kiln machine readiness snapshot for one host targeted by a canary rollout.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveHostGateStatus {
    pub host: String,
    pub known_in_fleet: bool,
    pub online: bool,
    pub paused: bool,
    pub draining: bool,
    pub tainted: bool,
    pub fenced: bool,
    #[serde(default = "crate::support::vec", skip_serializing_if = "Vec::is_empty")]
    pub blocking_reasons: Vec<String>,
}

impl LiveHostGateStatus {
    /// True iff the host is enrolled, online, unpaused, non-draining, untainted,
    /// unfenced, and free of any blocking diagnostics.
    #[must_use]
    pub fn is_promotable(&self) -> bool {
        self.known_in_fleet
            && self.online
            && !self.paused
            && !self.draining
            && !self.tainted
            && !self.fenced
            && self.blocking_reasons.is_empty()
    }

    /// Concise human-readable summary of all fail-closed blocking conditions.
    #[must_use]
    pub fn blocking_summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.known_in_fleet {
            parts.push(String::from("not enrolled in live fleet"));
        }
        if !self.online {
            parts.push(String::from("offline or status stale/unhealthy"));
        }
        if self.paused {
            parts.push(String::from("paused"));
        }
        if self.draining {
            parts.push(String::from("draining"));
        }
        if self.tainted {
            parts.push(String::from("blocked by scheduling taint"));
        }
        if self.fenced {
            parts.push(String::from("fenced by active Kiln claim"));
        }
        for reason in &self.blocking_reasons {
            if !parts.iter().any(|existing| existing == reason) {
                parts.push(reason.clone());
            }
        }
        if parts.is_empty() {
            String::from("ready")
        } else {
            truncate_summary(&parts.join("; "))
        }
    }
}

/// Deterministically evaluate an `onix-watchdog` host probe fail-closed.
///
/// Safety invariants:
/// - Stale probes (`probe_age_secs > effective_max_probe_age_secs`), missing or
///   mismatched `generation_digest`, sealed `aspen-vault`, unreachable
///   Tailscale, or malformed tokens ALWAYS fail closed immediately with
///   [`WatchdogHealthOutcome::Failed`] and [`WatchdogRolloutAction::AutoRollback`].
/// - Transient service convergence failures (`!creds_agent_healthy`,
///   `!systemd_units_active`, non-empty `failed_units`) yield
///   [`WatchdogHealthOutcome::Degraded`] + [`WatchdogRolloutAction::HoldAndRetry`]
///   while `probe.retry_attempt < policy.max_degraded_retries`, and escalate to
///   [`WatchdogHealthOutcome::Failed`] + [`WatchdogRolloutAction::AutoRollback`]
///   once the retry budget is exhausted.
#[must_use]
pub fn evaluate_watchdog_health_gate(
    probe: &WatchdogHealthProbe,
    policy: &WatchdogGatePolicy,
) -> WatchdogGateEvaluation {
    let mut hard_reasons: Vec<WatchdogGateFailureReason> = Vec::new();
    let mut degraded_reasons: Vec<WatchdogGateFailureReason> = Vec::new();

    if !bounded_token(&probe.host, MAX_ROLLOUT_TOKEN_BYTES) {
        hard_reasons.push(WatchdogGateFailureReason::InvalidProbe {
            field: String::from("host"),
            detail: String::from("host must be a non-empty ASCII token"),
        });
    }
    if policy.max_probe_age_secs == 0 {
        hard_reasons.push(WatchdogGateFailureReason::InvalidPolicy {
            field: String::from("max_probe_age_secs"),
            detail: String::from("max_probe_age_secs must be >= 1"),
        });
    }
    if probe.max_probe_age_secs == Some(0) {
        hard_reasons.push(WatchdogGateFailureReason::InvalidProbe {
            field: String::from("max_probe_age_secs"),
            detail: String::from("probe max_probe_age_secs must be >= 1"),
        });
    }
    if probe.failed_units.len() > MAX_WATCHDOG_FAILED_UNITS {
        hard_reasons.push(WatchdogGateFailureReason::InvalidProbe {
            field: String::from("failed_units"),
            detail: format!("failed_units exceeds cap ({MAX_WATCHDOG_FAILED_UNITS})"),
        });
    } else if probe
        .failed_units
        .iter()
        .any(|unit| !bounded_token(unit, MAX_ROLLOUT_TOKEN_BYTES))
    {
        hard_reasons.push(WatchdogGateFailureReason::InvalidProbe {
            field: String::from("failed_units"),
            detail: String::from("failed unit names must be non-empty ASCII tokens"),
        });
    }

    let policy_digest_valid = match &policy.expected_generation_digest {
        Some(expected) if !bounded_token(expected, MAX_ROLLOUT_TOKEN_BYTES) => {
            hard_reasons.push(WatchdogGateFailureReason::InvalidPolicy {
                field: String::from("expected_generation_digest"),
                detail: String::from("expected_generation_digest must be a non-empty ASCII token"),
            });
            false
        }
        Some(_) | None => true,
    };
    let probe_expected_valid = match &probe.expected_generation_digest {
        Some(expected) if !bounded_token(expected, MAX_ROLLOUT_TOKEN_BYTES) => {
            hard_reasons.push(WatchdogGateFailureReason::InvalidProbe {
                field: String::from("expected_generation_digest"),
                detail: String::from("expected_generation_digest must be a non-empty ASCII token"),
            });
            false
        }
        Some(_) | None => true,
    };
    let actual_digest_valid = match &probe.generation_digest {
        Some(actual) if !bounded_token(actual, MAX_ROLLOUT_TOKEN_BYTES) => {
            hard_reasons.push(WatchdogGateFailureReason::InvalidProbe {
                field: String::from("generation_digest"),
                detail: String::from("generation_digest must be a non-empty ASCII token"),
            });
            false
        }
        Some(_) | None => true,
    };

    // Fail-closed staleness check (probe can only tighten policy max age).
    let effective_max_age = match probe.max_probe_age_secs {
        Some(probe_cap) if probe_cap > 0 && policy.max_probe_age_secs > 0 => {
            probe_cap.min(policy.max_probe_age_secs)
        }
        Some(_) | None => policy.max_probe_age_secs,
    };
    if effective_max_age > 0 && probe.probe_age_secs > effective_max_age {
        hard_reasons.push(WatchdogGateFailureReason::StaleProbe {
            probe_age_secs: probe.probe_age_secs,
            max_probe_age_secs: effective_max_age,
        });
    }

    // Fail-closed generation digest check.
    if policy_digest_valid && probe_expected_valid {
        if let (Some(pol_exp), Some(probe_exp)) = (
            policy.expected_generation_digest.as_deref(),
            probe.expected_generation_digest.as_deref(),
        ) && pol_exp != probe_exp
        {
            hard_reasons.push(WatchdogGateFailureReason::GenerationDigestMismatch {
                expected: String::from(pol_exp),
                observed: String::from(probe_exp),
            });
        }
        let expected_digest = probe
            .expected_generation_digest
            .as_deref()
            .or(policy.expected_generation_digest.as_deref());
        if let Some(expected) = expected_digest
            && actual_digest_valid
        {
            match probe.generation_digest.as_deref() {
                None => {
                    hard_reasons.push(WatchdogGateFailureReason::MissingGenerationDigest {
                        expected: String::from(expected),
                    });
                }
                Some(observed) if observed != expected => {
                    hard_reasons.push(WatchdogGateFailureReason::GenerationDigestMismatch {
                        expected: String::from(expected),
                        observed: String::from(observed),
                    });
                }
                Some(_) => {}
            }
        }
    }

    // Hard security & mesh connectivity gates.
    if !probe.tailscale_reachable {
        hard_reasons.push(WatchdogGateFailureReason::TailscaleUnreachable);
    }
    if !probe.vault_unsealed {
        hard_reasons.push(WatchdogGateFailureReason::VaultSealed);
    }

    // Service convergence gates (retryable only within configured retry budget).
    if !probe.creds_agent_healthy {
        degraded_reasons.push(WatchdogGateFailureReason::CredsAgentUnhealthy);
    }
    if !probe.systemd_units_active {
        degraded_reasons.push(WatchdogGateFailureReason::SystemdUnitsInactive);
    }
    if !probe.failed_units.is_empty() && probe.failed_units.len() <= MAX_WATCHDOG_FAILED_UNITS {
        let mut sorted: BTreeSet<String> = BTreeSet::new();
        for unit in &probe.failed_units {
            if bounded_token(unit, MAX_ROLLOUT_TOKEN_BYTES) {
                sorted.insert(unit.clone());
            }
        }
        if !sorted.is_empty() {
            degraded_reasons.push(WatchdogGateFailureReason::FailedSystemdUnits {
                units: sorted.into_iter().collect(),
            });
        }
    }

    if !hard_reasons.is_empty() {
        let mut reasons = hard_reasons;
        reasons.extend(degraded_reasons);
        let summary = format_reason_summary("onix-watchdog gate failed", &probe.host, &reasons);
        return WatchdogGateEvaluation {
            host: probe.host.clone(),
            outcome: WatchdogHealthOutcome::Failed,
            action: WatchdogRolloutAction::AutoRollback,
            reasons,
            summary,
        };
    }

    if !degraded_reasons.is_empty() {
        if probe.retry_attempt < policy.max_degraded_retries {
            let next_attempt = probe.retry_attempt.saturating_add(1);
            let remaining_retries = policy.max_degraded_retries.saturating_sub(next_attempt);
            let summary = format_reason_summary(
                "onix-watchdog gate degraded (hold/retry)",
                &probe.host,
                &degraded_reasons,
            );
            return WatchdogGateEvaluation {
                host: probe.host.clone(),
                outcome: WatchdogHealthOutcome::Degraded,
                action: WatchdogRolloutAction::HoldAndRetry {
                    next_attempt,
                    remaining_retries,
                },
                reasons: degraded_reasons,
                summary,
            };
        }
        if policy.max_degraded_retries > 0 {
            degraded_reasons.push(WatchdogGateFailureReason::DegradedRetryBudgetExhausted {
                attempt: probe.retry_attempt,
                max_retries: policy.max_degraded_retries,
            });
        }
        let summary =
            format_reason_summary("onix-watchdog gate failed", &probe.host, &degraded_reasons);
        return WatchdogGateEvaluation {
            host: probe.host.clone(),
            outcome: WatchdogHealthOutcome::Failed,
            action: WatchdogRolloutAction::AutoRollback,
            reasons: degraded_reasons,
            summary,
        };
    }

    WatchdogGateEvaluation {
        host: probe.host.clone(),
        outcome: WatchdogHealthOutcome::Healthy,
        action: WatchdogRolloutAction::AdvanceNextWave,
        reasons: Vec::new(),
        summary: truncate_summary(&format!(
            "onix-watchdog health gate passed for `{}`",
            probe.host
        )),
    }
}

fn format_reason_summary(
    prefix: &str,
    host: &str,
    reasons: &[WatchdogGateFailureReason],
) -> String {
    let joined: Vec<String> = reasons.iter().map(|reason| format!("{reason}")).collect();
    truncate_summary(&format!("{prefix} on `{host}`: {}", joined.join("; ")))
}

fn truncate_summary(raw: &str) -> String {
    if bounded_line(raw, MAX_ROLLOUT_REASON_BYTES) {
        return String::from(raw);
    }
    let mut clean = String::new();
    for ch in raw
        .trim()
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
    {
        if clean.len().saturating_add(ch.len_utf8()) > MAX_ROLLOUT_REASON_BYTES {
            break;
        }
        clean.push(ch);
    }
    clean
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec;

    use super::{
        DEFAULT_MAX_WATCHDOG_PROBE_AGE_SECS, LiveHostGateStatus, WatchdogGateFailureReason,
        WatchdogGatePolicy, WatchdogHealthOutcome, WatchdogHealthProbe, WatchdogRolloutAction,
        evaluate_watchdog_health_gate,
    };

    fn healthy_probe(host: &str, digest: &str) -> WatchdogHealthProbe {
        WatchdogHealthProbe {
            host: String::from(host),
            systemd_units_active: true,
            failed_units: vec![],
            creds_agent_healthy: true,
            vault_unsealed: true,
            tailscale_reachable: true,
            generation_digest: Some(String::from(digest)),
            expected_generation_digest: None,
            probe_age_secs: 4,
            max_probe_age_secs: None,
            retry_attempt: 0,
        }
    }

    #[test]
    fn healthy_probe_with_matching_digest_and_fresh_age_advances_wave() {
        let probe = healthy_probe("aspen2", "sha256:gen413");
        let policy = WatchdogGatePolicy {
            max_probe_age_secs: 60,
            expected_generation_digest: Some(String::from("sha256:gen413")),
            max_degraded_retries: 2,
        };

        let eval = evaluate_watchdog_health_gate(&probe, &policy);
        assert_eq!(eval.outcome, WatchdogHealthOutcome::Healthy);
        assert_eq!(eval.action, WatchdogRolloutAction::AdvanceNextWave);
        assert!(eval.reasons.is_empty());
        assert!(eval.summary.contains("aspen2"));
    }

    #[test]
    fn stale_probe_fails_closed_even_when_all_services_report_healthy() {
        let mut probe = healthy_probe("aspen2", "sha256:gen413");
        probe.probe_age_secs = DEFAULT_MAX_WATCHDOG_PROBE_AGE_SECS + 1;
        let policy = WatchdogGatePolicy {
            max_probe_age_secs: DEFAULT_MAX_WATCHDOG_PROBE_AGE_SECS,
            expected_generation_digest: Some(String::from("sha256:gen413")),
            max_degraded_retries: 3,
        };

        let eval = evaluate_watchdog_health_gate(&probe, &policy);
        assert_eq!(eval.outcome, WatchdogHealthOutcome::Failed);
        assert_eq!(eval.action, WatchdogRolloutAction::AutoRollback);
        assert!(
            eval.reasons
                .contains(&WatchdogGateFailureReason::StaleProbe {
                    probe_age_secs: 61,
                    max_probe_age_secs: 60,
                })
        );
    }

    #[test]
    fn per_probe_max_age_can_tighten_but_never_loosen_policy_bound() {
        let mut tightened = healthy_probe("aspen2", "sha256:gen413");
        tightened.probe_age_secs = 20;
        tightened.max_probe_age_secs = Some(15);
        let policy = WatchdogGatePolicy {
            max_probe_age_secs: 60,
            expected_generation_digest: None,
            max_degraded_retries: 0,
        };
        let eval_tight = evaluate_watchdog_health_gate(&tightened, &policy);
        assert_eq!(eval_tight.outcome, WatchdogHealthOutcome::Failed);
        assert_eq!(eval_tight.action, WatchdogRolloutAction::AutoRollback);
        assert!(
            eval_tight
                .reasons
                .contains(&WatchdogGateFailureReason::StaleProbe {
                    probe_age_secs: 20,
                    max_probe_age_secs: 15,
                })
        );

        let mut loosened = healthy_probe("aspen2", "sha256:gen413");
        loosened.probe_age_secs = 75;
        loosened.max_probe_age_secs = Some(120);
        let eval_loose = evaluate_watchdog_health_gate(&loosened, &policy);
        assert_eq!(eval_loose.outcome, WatchdogHealthOutcome::Failed);
        assert!(
            eval_loose
                .reasons
                .contains(&WatchdogGateFailureReason::StaleProbe {
                    probe_age_secs: 75,
                    max_probe_age_secs: 60,
                })
        );
    }

    #[test]
    fn missing_or_mismatched_generation_digest_fails_closed_immediately() {
        let policy = WatchdogGatePolicy {
            max_probe_age_secs: 60,
            expected_generation_digest: Some(String::from("sha256:expected")),
            max_degraded_retries: 3,
        };

        let mut missing = healthy_probe("aspen2", "sha256:expected");
        missing.generation_digest = None;
        let eval_missing = evaluate_watchdog_health_gate(&missing, &policy);
        assert_eq!(eval_missing.outcome, WatchdogHealthOutcome::Failed);
        assert_eq!(eval_missing.action, WatchdogRolloutAction::AutoRollback);
        assert!(eval_missing.reasons.contains(
            &WatchdogGateFailureReason::MissingGenerationDigest {
                expected: String::from("sha256:expected"),
            }
        ));

        let wrong = healthy_probe("aspen2", "sha256:old-gen");
        let eval_wrong = evaluate_watchdog_health_gate(&wrong, &policy);
        assert_eq!(eval_wrong.outcome, WatchdogHealthOutcome::Failed);
        assert_eq!(eval_wrong.action, WatchdogRolloutAction::AutoRollback);
        assert!(eval_wrong.reasons.contains(
            &WatchdogGateFailureReason::GenerationDigestMismatch {
                expected: String::from("sha256:expected"),
                observed: String::from("sha256:old-gen"),
            }
        ));
    }

    #[test]
    fn sealed_vault_and_unreachable_tailscale_always_trigger_auto_rollback() {
        let policy = WatchdogGatePolicy {
            max_probe_age_secs: 60,
            expected_generation_digest: None,
            max_degraded_retries: 5,
        };

        let mut sealed = healthy_probe("aspen2", "sha256:gen413");
        sealed.vault_unsealed = false;
        let eval_sealed = evaluate_watchdog_health_gate(&sealed, &policy);
        assert_eq!(eval_sealed.outcome, WatchdogHealthOutcome::Failed);
        assert_eq!(eval_sealed.action, WatchdogRolloutAction::AutoRollback);
        assert!(
            eval_sealed
                .reasons
                .contains(&WatchdogGateFailureReason::VaultSealed)
        );

        let mut unreachable = healthy_probe("aspen2", "sha256:gen413");
        unreachable.tailscale_reachable = false;
        let eval_ts = evaluate_watchdog_health_gate(&unreachable, &policy);
        assert_eq!(eval_ts.outcome, WatchdogHealthOutcome::Failed);
        assert_eq!(eval_ts.action, WatchdogRolloutAction::AutoRollback);
        assert!(
            eval_ts
                .reasons
                .contains(&WatchdogGateFailureReason::TailscaleUnreachable)
        );
    }

    #[test]
    fn degraded_systemd_or_creds_agent_holds_within_retry_budget_then_rolls_back() {
        let policy = WatchdogGatePolicy {
            max_probe_age_secs: 60,
            expected_generation_digest: Some(String::from("sha256:gen413")),
            max_degraded_retries: 2,
        };

        let mut probe = healthy_probe("aspen2", "sha256:gen413");
        probe.systemd_units_active = false;
        probe.failed_units = vec![
            String::from("onix-creds-agent.service"),
            String::from("aspen-sync.service"),
        ];
        probe.creds_agent_healthy = false;
        probe.retry_attempt = 0;

        let eval0 = evaluate_watchdog_health_gate(&probe, &policy);
        assert_eq!(eval0.outcome, WatchdogHealthOutcome::Degraded);
        assert_eq!(
            eval0.action,
            WatchdogRolloutAction::HoldAndRetry {
                next_attempt: 1,
                remaining_retries: 1,
            }
        );
        assert!(
            eval0
                .reasons
                .contains(&WatchdogGateFailureReason::CredsAgentUnhealthy)
        );
        assert!(
            eval0
                .reasons
                .contains(&WatchdogGateFailureReason::SystemdUnitsInactive)
        );
        assert!(
            eval0
                .reasons
                .contains(&WatchdogGateFailureReason::FailedSystemdUnits {
                    units: vec![
                        String::from("aspen-sync.service"),
                        String::from("onix-creds-agent.service"),
                    ],
                })
        );

        probe.retry_attempt = 1;
        let eval1 = evaluate_watchdog_health_gate(&probe, &policy);
        assert_eq!(eval1.outcome, WatchdogHealthOutcome::Degraded);
        assert_eq!(
            eval1.action,
            WatchdogRolloutAction::HoldAndRetry {
                next_attempt: 2,
                remaining_retries: 0,
            }
        );

        probe.retry_attempt = 2;
        let eval2 = evaluate_watchdog_health_gate(&probe, &policy);
        assert_eq!(eval2.outcome, WatchdogHealthOutcome::Failed);
        assert_eq!(eval2.action, WatchdogRolloutAction::AutoRollback);
        assert!(
            eval2
                .reasons
                .contains(&WatchdogGateFailureReason::DegradedRetryBudgetExhausted {
                    attempt: 2,
                    max_retries: 2,
                })
        );
    }

    #[test]
    fn zero_retry_budget_rolls_back_immediately_on_failed_units() {
        let mut probe = healthy_probe("aspen2", "sha256:gen413");
        probe.failed_units = vec![String::from("nix-daemon.service")];
        let eval = evaluate_watchdog_health_gate(&probe, &WatchdogGatePolicy::default());
        assert_eq!(eval.outcome, WatchdogHealthOutcome::Failed);
        assert_eq!(eval.action, WatchdogRolloutAction::AutoRollback);
        assert!(
            eval.reasons
                .contains(&WatchdogGateFailureReason::FailedSystemdUnits {
                    units: vec![String::from("nix-daemon.service")],
                })
        );
    }

    #[test]
    fn live_host_gate_status_reports_promotable_and_blocking_summaries() {
        let ready = LiveHostGateStatus {
            host: String::from("aspen2"),
            known_in_fleet: true,
            online: true,
            paused: false,
            draining: false,
            tainted: false,
            fenced: false,
            blocking_reasons: vec![],
        };
        assert!(ready.is_promotable());
        assert_eq!(ready.blocking_summary(), "ready");

        let blocked = LiveHostGateStatus {
            host: String::from("aspen1"),
            known_in_fleet: true,
            online: false,
            paused: true,
            draining: false,
            tainted: false,
            fenced: true,
            blocking_reasons: vec![String::from("active claim on aspen1 system")],
        };
        assert!(!blocked.is_promotable());
        let summary = blocked.blocking_summary();
        assert!(summary.contains("offline"));
        assert!(summary.contains("paused"));
        assert!(summary.contains("fenced"));
        assert!(summary.contains("active claim"));
    }
}
