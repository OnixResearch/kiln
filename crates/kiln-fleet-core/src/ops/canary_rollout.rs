//! Pure deterministic Canary-Gated Rolling Fleet Upgrade FSM (`no_std + alloc`).
//!
//! Coordinates whole-fleet NixOS topology rollouts in ordered waves (e.g.
//! Wave 0 canary `aspen2` -> live health proof (`Tailscale` + `onix-creds-agent`
//! + `aspen-vault` + `onix-watchdog`) -> Wave 1 `aspen1` -> Wave 2 `britton-mac-pro`).
//!
//! Safety invariants:
//! - Rejects malformed plans fail-closed (empty waves, empty host lists,
//!   duplicate hosts across/within waves, waves without health gates, zero
//!   `fence_epoch`, or zero watchdog timeout).
//! - Enforces strictly monotonic Kiln `fence_epoch` on every event: any stale
//!   event with `event_fence < active_fence_epoch` (starting at `plan.fence_epoch`)
//!   is rejected with [`RolloutError::StaleFence`].
//! - On ANY deploy failure, health-check failure, or watchdog timeout in a wave,
//!   immediately halts all subsequent waves, transitions to
//!   [`RolloutState::AbortedAndRolledBack`], and emits explicit
//!   [`RolloutCommand::RollbackHost`] commands for the wave's hosts.
//! - Full deterministic JSON serialization (`#[serde(deny_unknown_fields)]`)
//!   suitable for Kiln WAL and audit persistence.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::support::{bounded_line, bounded_token};

pub use crate::ops::watchdog_gate::{
    DEFAULT_MAX_WATCHDOG_PROBE_AGE_SECS, LiveHostGateStatus, MAX_WATCHDOG_FAILED_UNITS,
    WatchdogGateEvaluation, WatchdogGateFailureReason, WatchdogGatePolicy, WatchdogHealthOutcome,
    WatchdogHealthProbe, WatchdogRolloutAction, evaluate_watchdog_health_gate,
};

/// Maximum UTF-8 byte length accepted for identifier tokens.
pub const MAX_ROLLOUT_TOKEN_BYTES: usize = 256;

/// Maximum UTF-8 byte length retained for human-readable failure diagnostics.
pub const MAX_ROLLOUT_REASON_BYTES: usize = 512;

/// Live health proof gate required before a wave can advance.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum HealthGate {
    Tailscale,
    OnixCredsAgent,
    AspenVault,
    OnixWatchdog,
    Custom { name: String },
}

impl HealthGate {
    /// Standard 4-gate fleet health proof: Tailscale, onix-creds-agent,
    /// aspen-vault, and onix-watchdog.
    #[must_use]
    pub fn standard_fleet_gates() -> Vec<Self> {
        vec![
            Self::Tailscale,
            Self::OnixCredsAgent,
            Self::AspenVault,
            Self::OnixWatchdog,
        ]
    }

    /// Canonical label for diagnostics and logs.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Tailscale => "tailscale",
            Self::OnixCredsAgent => "onix-creds-agent",
            Self::AspenVault => "aspen-vault",
            Self::OnixWatchdog => "onix-watchdog",
            Self::Custom { name } => name.as_str(),
        }
    }
}

/// One host targeted in a [`RolloutWave`], paired with its rollback generation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RolloutHostTarget {
    pub host: String,
    /// Pre-rollout generation (`$PREV_GEN`) to restore on wave failure.
    pub previous_generation: String,
}

/// One ordered rollout wave with mandatory health gates and watchdog bound.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RolloutWave {
    pub name: String,
    pub hosts: Vec<RolloutHostTarget>,
    pub required_health_gates: Vec<HealthGate>,
    pub watchdog_timeout_ms: u64,
}

/// Immutable topology rollout plan validated before constructing the FSM.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RolloutPlan {
    pub rollout_id: String,
    pub commit_sha: String,
    pub waves: Vec<RolloutWave>,
    pub fence_epoch: u64,
}

impl RolloutPlan {
    /// Validate plan invariants fail-closed.
    pub fn validate(&self) -> Result<(), RolloutError> {
        if !bounded_token(&self.rollout_id, MAX_ROLLOUT_TOKEN_BYTES) {
            return Err(RolloutError::InvalidPlan {
                field: String::from("rollout_id"),
                reason: String::from("rollout_id must be a non-empty ASCII token"),
            });
        }
        if !bounded_token(&self.commit_sha, MAX_ROLLOUT_TOKEN_BYTES) {
            return Err(RolloutError::InvalidPlan {
                field: String::from("commit_sha"),
                reason: String::from("commit_sha must be a non-empty ASCII token"),
            });
        }
        if self.fence_epoch == 0 {
            return Err(RolloutError::InvalidFenceEpoch);
        }
        if self.waves.is_empty() {
            return Err(RolloutError::EmptyWaves);
        }

        let mut seen_hosts: BTreeSet<&str> = BTreeSet::new();
        for (wave_idx, wave) in self.waves.iter().enumerate() {
            if !bounded_token(&wave.name, MAX_ROLLOUT_TOKEN_BYTES) {
                return Err(RolloutError::InvalidPlan {
                    field: format!("waves[{wave_idx}].name"),
                    reason: String::from("wave name must be a non-empty ASCII token"),
                });
            }
            if wave.hosts.is_empty() {
                return Err(RolloutError::EmptyWaveHosts { wave_idx });
            }
            if wave.required_health_gates.is_empty() {
                return Err(RolloutError::MissingHealthGates { wave_idx });
            }
            if wave.watchdog_timeout_ms == 0 {
                return Err(RolloutError::InvalidWatchdogTimeout { wave_idx });
            }

            let mut seen_gates: BTreeSet<&HealthGate> = BTreeSet::new();
            for gate in &wave.required_health_gates {
                if let HealthGate::Custom { name } = gate
                    && !bounded_token(name, MAX_ROLLOUT_TOKEN_BYTES)
                {
                    return Err(RolloutError::InvalidPlan {
                        field: format!("waves[{wave_idx}].required_health_gates"),
                        reason: String::from(
                            "custom health gate name must be a non-empty ASCII token",
                        ),
                    });
                }
                if !seen_gates.insert(gate) {
                    return Err(RolloutError::DuplicateHealthGate { wave_idx });
                }
            }

            for target in &wave.hosts {
                if !bounded_token(&target.host, MAX_ROLLOUT_TOKEN_BYTES) {
                    return Err(RolloutError::InvalidPlan {
                        field: format!("waves[{wave_idx}].hosts.host"),
                        reason: String::from("host must be a non-empty ASCII token"),
                    });
                }
                if !bounded_token(&target.previous_generation, MAX_ROLLOUT_TOKEN_BYTES) {
                    return Err(RolloutError::InvalidPlan {
                        field: format!("waves[{wave_idx}].hosts.previous_generation"),
                        reason: String::from("previous_generation must be a non-empty ASCII token"),
                    });
                }
                if !seen_hosts.insert(target.host.as_str()) {
                    return Err(RolloutError::DuplicateHost {
                        host: target.host.clone(),
                    });
                }
            }
        }

        Ok(())
    }

    /// All host names across all waves in canonical wave order.
    #[must_use]
    pub fn all_hosts(&self) -> Vec<String> {
        self.waves
            .iter()
            .flat_map(|wave| wave.hosts.iter().map(|t| t.host.clone()))
            .collect()
    }
}

/// Deterministic lifecycle state of a [`CanaryRolloutMachine`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RolloutState {
    Pending,
    Fencing,
    DeployingWave {
        wave_idx: usize,
    },
    AwaitingHealthProof {
        wave_idx: usize,
    },
    Advancing {
        completed_wave: usize,
    },
    Completed,
    AbortedAndRolledBack {
        failed_wave: usize,
        failed_host: String,
        reason: String,
    },
}

impl RolloutState {
    /// True if the rollout has reached a terminal outcome.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::AbortedAndRolledBack { .. })
    }

    #[must_use]
    const fn label(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Fencing => "fencing",
            Self::DeployingWave { .. } => "deploying_wave",
            Self::AwaitingHealthProof { .. } => "awaiting_health_proof",
            Self::Advancing { .. } => "advancing",
            Self::Completed => "completed",
            Self::AbortedAndRolledBack { .. } => "aborted_and_rolled_back",
        }
    }
}

/// Input event driving one deterministic transition of [`CanaryRolloutMachine`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RolloutEvent {
    Start {
        event_fence: u64,
    },
    FenceAcquired {
        event_fence: u64,
    },
    HostDeploySucceeded {
        event_fence: u64,
        wave_idx: usize,
        host: String,
    },
    HostDeployFailed {
        event_fence: u64,
        wave_idx: usize,
        host: String,
        reason: String,
    },
    HealthCheckReported {
        event_fence: u64,
        wave_idx: usize,
        host: String,
        gate: HealthGate,
        healthy: bool,
        #[serde(
            default = "crate::support::none",
            skip_serializing_if = "Option::is_none"
        )]
        detail: Option<String>,
    },
    WatchdogTimeout {
        event_fence: u64,
        wave_idx: usize,
        host: String,
        elapsed_ms: u64,
    },
    WatchdogProbeReported {
        event_fence: u64,
        wave_idx: usize,
        probe: WatchdogHealthProbe,
        #[serde(
            default = "crate::support::none",
            skip_serializing_if = "Option::is_none"
        )]
        policy: Option<WatchdogGatePolicy>,
    },
    AdvanceWave {
        event_fence: u64,
    },
    Abort {
        event_fence: u64,
        reason: String,
    },
}

impl RolloutEvent {
    #[must_use]
    const fn fence(&self) -> u64 {
        match self {
            Self::Start { event_fence }
            | Self::FenceAcquired { event_fence }
            | Self::HostDeploySucceeded { event_fence, .. }
            | Self::HostDeployFailed { event_fence, .. }
            | Self::HealthCheckReported { event_fence, .. }
            | Self::WatchdogTimeout { event_fence, .. }
            | Self::WatchdogProbeReported { event_fence, .. }
            | Self::AdvanceWave { event_fence }
            | Self::Abort { event_fence, .. } => *event_fence,
        }
    }

    #[must_use]
    const fn label(&self) -> &'static str {
        match self {
            Self::Start { .. } => "start",
            Self::FenceAcquired { .. } => "fence_acquired",
            Self::HostDeploySucceeded { .. } => "host_deploy_succeeded",
            Self::HostDeployFailed { .. } => "host_deploy_failed",
            Self::HealthCheckReported { .. } => "health_check_reported",
            Self::WatchdogTimeout { .. } => "watchdog_timeout",
            Self::WatchdogProbeReported { .. } => "watchdog_probe_reported",
            Self::AdvanceWave { .. } => "advance_wave",
            Self::Abort { .. } => "abort",
        }
    }
}

/// Pure side-effect command emitted by [`CanaryRolloutMachine::handle_event`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RolloutCommand {
    AcquireFleetFence {
        rollout_id: String,
        hosts: Vec<String>,
        min_fence_epoch: u64,
    },
    DeployHost {
        rollout_id: String,
        wave_idx: usize,
        host: String,
        commit_sha: String,
        fence_epoch: u64,
    },
    VerifyHealthGates {
        rollout_id: String,
        wave_idx: usize,
        host: String,
        gates: Vec<HealthGate>,
        watchdog_timeout_ms: u64,
    },
    RollbackHost {
        host: String,
        target_generation: String,
    },
    ReleaseFleetFence {
        rollout_id: String,
        fence_epoch: u64,
    },
}

/// Fail-closed error returned on invalid plan construction or rejected event.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RolloutError {
    InvalidPlan { field: String, reason: String },
    EmptyWaves,
    EmptyWaveHosts { wave_idx: usize },
    MissingHealthGates { wave_idx: usize },
    DuplicateHost { host: String },
    DuplicateHealthGate { wave_idx: usize },
    InvalidFenceEpoch,
    InvalidWatchdogTimeout { wave_idx: usize },
    StaleFence { expected_min: u64, observed: u64 },
    InvalidTransition { state: String, event: String },
    WaveMismatch { expected: usize, observed: usize },
    UnknownHostInWave { wave_idx: usize, host: String },
    UnexpectedHealthGate { wave_idx: usize, gate: HealthGate },
    AlreadyTerminal,
}

impl fmt::Display for RolloutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPlan { field, reason } => {
                write!(f, "invalid rollout plan field `{field}`: {reason}")
            }
            Self::EmptyWaves => f.write_str("rollout plan must contain at least one wave"),
            Self::EmptyWaveHosts { wave_idx } => {
                write!(f, "rollout wave {wave_idx} must contain at least one host")
            }
            Self::MissingHealthGates { wave_idx } => {
                write!(
                    f,
                    "rollout wave {wave_idx} must declare at least one health gate"
                )
            }
            Self::DuplicateHost { host } => {
                write!(f, "host `{host}` appears more than once in rollout plan")
            }
            Self::DuplicateHealthGate { wave_idx } => {
                write!(
                    f,
                    "rollout wave {wave_idx} contains a duplicate health gate"
                )
            }
            Self::InvalidFenceEpoch => f.write_str("rollout plan fence_epoch must be >= 1"),
            Self::InvalidWatchdogTimeout { wave_idx } => {
                write!(
                    f,
                    "rollout wave {wave_idx} watchdog_timeout_ms must be >= 1"
                )
            }
            Self::StaleFence {
                expected_min,
                observed,
            } => write!(
                f,
                "stale Kiln fence epoch: observed {observed} < minimum {expected_min}"
            ),
            Self::InvalidTransition { state, event } => {
                write!(f, "event `{event}` is not permitted in state `{state}`")
            }
            Self::WaveMismatch { expected, observed } => {
                write!(
                    f,
                    "event targets wave {observed}, but active wave is {expected}"
                )
            }
            Self::UnknownHostInWave { wave_idx, host } => {
                write!(
                    f,
                    "host `{host}` is not a member of rollout wave {wave_idx}"
                )
            }
            Self::UnexpectedHealthGate { wave_idx, gate } => {
                write!(
                    f,
                    "health gate `{}` is not required by rollout wave {wave_idx}",
                    gate.label()
                )
            }
            Self::AlreadyTerminal => {
                f.write_str("rollout state machine is already in a terminal state")
            }
        }
    }
}

impl core::error::Error for RolloutError {}

/// Serializable deterministic state machine for canary-gated fleet rollouts.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanaryRolloutMachine {
    pub plan: RolloutPlan,
    pub state: RolloutState,
    /// Monotonic Kiln fence watermark (starts at `plan.fence_epoch`).
    pub active_fence_epoch: u64,
    #[serde(default = "crate::support::set")]
    pub deployed_hosts_in_wave: BTreeSet<String>,
    #[serde(default = "crate::support::map")]
    pub passed_gates_in_wave: BTreeMap<String, BTreeSet<HealthGate>>,
    #[serde(default = "crate::support::vec")]
    pub completed_waves: Vec<usize>,
    #[serde(default = "crate::support::vec")]
    pub rolled_back_hosts: Vec<String>,
}

impl CanaryRolloutMachine {
    /// Construct a fresh rollout state machine in [`RolloutState::Pending`]
    /// after validating all [`RolloutPlan`] invariants fail-closed.
    pub fn new(plan: RolloutPlan) -> Result<Self, RolloutError> {
        plan.validate()?;
        let active_fence_epoch = plan.fence_epoch;
        Ok(Self {
            plan,
            state: RolloutState::Pending,
            active_fence_epoch,
            deployed_hosts_in_wave: BTreeSet::new(),
            passed_gates_in_wave: BTreeMap::new(),
            completed_waves: Vec::new(),
            rolled_back_hosts: Vec::new(),
        })
    }

    /// Current FSM state.
    #[must_use]
    pub const fn state(&self) -> &RolloutState {
        &self.state
    }

    /// Current monotonic Kiln fence watermark.
    #[must_use]
    pub const fn active_fence_epoch(&self) -> u64 {
        self.active_fence_epoch
    }

    /// Apply one event atomically, returning ordered [`RolloutCommand`]s to
    /// execute in the imperative shell.
    ///
    /// On error, internal state is left completely unmodified.
    pub fn handle_event(
        &mut self,
        event: RolloutEvent,
    ) -> Result<Vec<RolloutCommand>, RolloutError> {
        let observed_fence = event.fence();
        if observed_fence < self.active_fence_epoch {
            return Err(RolloutError::StaleFence {
                expected_min: self.active_fence_epoch,
                observed: observed_fence,
            });
        }
        if self.state.is_terminal() {
            return Err(RolloutError::AlreadyTerminal);
        }

        match (&self.state, event) {
            (RolloutState::Pending, RolloutEvent::Start { event_fence }) => {
                self.ratchet_fence(event_fence);
                self.state = RolloutState::Fencing;
                Ok(vec![RolloutCommand::AcquireFleetFence {
                    rollout_id: self.plan.rollout_id.clone(),
                    hosts: self.plan.all_hosts(),
                    min_fence_epoch: self.active_fence_epoch,
                }])
            }

            (RolloutState::Fencing, RolloutEvent::FenceAcquired { event_fence }) => {
                self.ratchet_fence(event_fence);
                self.enter_deploy_wave(0)
            }

            (
                RolloutState::DeployingWave { wave_idx: cur },
                RolloutEvent::HostDeploySucceeded {
                    event_fence,
                    wave_idx,
                    host,
                },
            ) => {
                let cur = *cur;
                if wave_idx != cur {
                    return Err(RolloutError::WaveMismatch {
                        expected: cur,
                        observed: wave_idx,
                    });
                }
                let wave = self.wave_ref(cur)?;
                if !wave.hosts.iter().any(|t| t.host == host) {
                    return Err(RolloutError::UnknownHostInWave {
                        wave_idx: cur,
                        host,
                    });
                }

                self.ratchet_fence(event_fence);
                self.deployed_hosts_in_wave.insert(host);

                let all_deployed = self
                    .wave_ref(cur)?
                    .hosts
                    .iter()
                    .all(|t| self.deployed_hosts_in_wave.contains(&t.host));

                if all_deployed {
                    self.passed_gates_in_wave.clear();
                    self.state = RolloutState::AwaitingHealthProof { wave_idx: cur };
                    let commands = self.build_verify_commands(cur)?;
                    Ok(commands)
                } else {
                    Ok(Vec::new())
                }
            }

            (
                RolloutState::DeployingWave { wave_idx: cur },
                RolloutEvent::HostDeployFailed {
                    event_fence,
                    wave_idx,
                    host,
                    reason,
                },
            ) => {
                let cur = *cur;
                if wave_idx != cur {
                    return Err(RolloutError::WaveMismatch {
                        expected: cur,
                        observed: wave_idx,
                    });
                }
                let wave = self.wave_ref(cur)?;
                if !wave.hosts.iter().any(|t| t.host == host) {
                    return Err(RolloutError::UnknownHostInWave {
                        wave_idx: cur,
                        host,
                    });
                }
                self.ratchet_fence(event_fence);
                let clean = sanitize_reason(&reason, "host deployment failed");
                Ok(self.abort_and_rollback_wave(cur, host, clean))
            }

            (
                RolloutState::AwaitingHealthProof { wave_idx: cur },
                RolloutEvent::HealthCheckReported {
                    event_fence,
                    wave_idx,
                    host,
                    gate,
                    healthy,
                    detail,
                },
            ) => {
                let cur = *cur;
                if wave_idx != cur {
                    return Err(RolloutError::WaveMismatch {
                        expected: cur,
                        observed: wave_idx,
                    });
                }
                let wave = self.wave_ref(cur)?;
                if !wave.hosts.iter().any(|t| t.host == host) {
                    return Err(RolloutError::UnknownHostInWave {
                        wave_idx: cur,
                        host,
                    });
                }
                if !wave.required_health_gates.contains(&gate) {
                    return Err(RolloutError::UnexpectedHealthGate {
                        wave_idx: cur,
                        gate,
                    });
                }

                self.ratchet_fence(event_fence);

                if !healthy {
                    let fallback = format!("health gate `{}` failed", gate.label());
                    let reason = match detail.as_deref() {
                        Some(msg) => {
                            let clean_msg = sanitize_reason(msg, &fallback);
                            sanitize_reason(
                                &format!("health gate `{}` failed: {clean_msg}", gate.label()),
                                &fallback,
                            )
                        }
                        None => fallback,
                    };
                    return Ok(self.abort_and_rollback_wave(cur, host, reason));
                }

                self.passed_gates_in_wave
                    .entry(host)
                    .or_default()
                    .insert(gate);

                let wave = self.wave_ref(cur)?;
                let all_healthy = wave.hosts.iter().all(|target| {
                    self.passed_gates_in_wave
                        .get(&target.host)
                        .is_some_and(|passed| {
                            wave.required_health_gates
                                .iter()
                                .all(|req| passed.contains(req))
                        })
                });

                if all_healthy {
                    self.completed_waves.push(cur);
                    self.state = RolloutState::Advancing {
                        completed_wave: cur,
                    };
                }
                Ok(Vec::new())
            }

            (
                RolloutState::DeployingWave { wave_idx: cur }
                | RolloutState::AwaitingHealthProof { wave_idx: cur },
                RolloutEvent::WatchdogTimeout {
                    event_fence,
                    wave_idx,
                    host,
                    elapsed_ms,
                },
            ) => {
                let cur = *cur;
                if wave_idx != cur {
                    return Err(RolloutError::WaveMismatch {
                        expected: cur,
                        observed: wave_idx,
                    });
                }
                let wave = self.wave_ref(cur)?;
                if !wave.hosts.iter().any(|t| t.host == host) {
                    return Err(RolloutError::UnknownHostInWave {
                        wave_idx: cur,
                        host,
                    });
                }
                let timeout_ms = wave.watchdog_timeout_ms;
                self.ratchet_fence(event_fence);
                let reason =
                    format!("watchdog timeout after {elapsed_ms}ms (limit {timeout_ms}ms)");
                Ok(self.abort_and_rollback_wave(cur, host, reason))
            }

            (
                RolloutState::AwaitingHealthProof { wave_idx: cur },
                RolloutEvent::WatchdogProbeReported {
                    event_fence,
                    wave_idx,
                    probe,
                    policy,
                },
            ) => {
                let _ = cur;
                let effective_policy = policy.unwrap_or_default();
                let (_eval, commands) =
                    self.apply_watchdog_probe(event_fence, wave_idx, &probe, &effective_policy)?;
                Ok(commands)
            }

            (
                RolloutState::Advancing { completed_wave },
                RolloutEvent::AdvanceWave { event_fence },
            ) => {
                let completed_wave = *completed_wave;
                self.ratchet_fence(event_fence);
                let next_wave = completed_wave.saturating_add(1);
                if next_wave < self.plan.waves.len() {
                    self.enter_deploy_wave(next_wave)
                } else {
                    self.deployed_hosts_in_wave.clear();
                    self.passed_gates_in_wave.clear();
                    self.state = RolloutState::Completed;
                    Ok(vec![RolloutCommand::ReleaseFleetFence {
                        rollout_id: self.plan.rollout_id.clone(),
                        fence_epoch: self.active_fence_epoch,
                    }])
                }
            }

            (
                state,
                RolloutEvent::Abort {
                    event_fence,
                    reason,
                },
            ) => {
                let clean = sanitize_reason(&reason, "operator aborted rollout");
                let active_wave = match state {
                    RolloutState::DeployingWave { wave_idx }
                    | RolloutState::AwaitingHealthProof { wave_idx } => Some(*wave_idx),
                    RolloutState::Pending
                    | RolloutState::Fencing
                    | RolloutState::Advancing { .. }
                    | RolloutState::Completed
                    | RolloutState::AbortedAndRolledBack { .. } => None,
                };
                self.ratchet_fence(event_fence);
                if let Some(wave_idx) = active_wave {
                    let host = self
                        .plan
                        .waves
                        .get(wave_idx)
                        .and_then(|w| w.hosts.first())
                        .map_or_else(|| String::from("unknown"), |t| t.host.clone());
                    Ok(self.abort_and_rollback_wave(wave_idx, host, clean))
                } else {
                    let release = !matches!(self.state, RolloutState::Pending);
                    self.state = RolloutState::AbortedAndRolledBack {
                        failed_wave: self.completed_waves.len(),
                        failed_host: String::from("none"),
                        reason: clean,
                    };
                    if release {
                        Ok(vec![RolloutCommand::ReleaseFleetFence {
                            rollout_id: self.plan.rollout_id.clone(),
                            fence_epoch: self.active_fence_epoch,
                        }])
                    } else {
                        Ok(Vec::new())
                    }
                }
            }

            (
                RolloutState::Pending,
                event @ (RolloutEvent::FenceAcquired { .. }
                | RolloutEvent::HostDeploySucceeded { .. }
                | RolloutEvent::HostDeployFailed { .. }
                | RolloutEvent::HealthCheckReported { .. }
                | RolloutEvent::WatchdogTimeout { .. }
                | RolloutEvent::WatchdogProbeReported { .. }
                | RolloutEvent::AdvanceWave { .. }),
            )
            | (
                RolloutState::Fencing,
                event @ (RolloutEvent::Start { .. }
                | RolloutEvent::HostDeploySucceeded { .. }
                | RolloutEvent::HostDeployFailed { .. }
                | RolloutEvent::HealthCheckReported { .. }
                | RolloutEvent::WatchdogTimeout { .. }
                | RolloutEvent::WatchdogProbeReported { .. }
                | RolloutEvent::AdvanceWave { .. }),
            )
            | (
                RolloutState::DeployingWave { .. },
                event @ (RolloutEvent::Start { .. }
                | RolloutEvent::FenceAcquired { .. }
                | RolloutEvent::HealthCheckReported { .. }
                | RolloutEvent::WatchdogProbeReported { .. }
                | RolloutEvent::AdvanceWave { .. }),
            )
            | (
                RolloutState::AwaitingHealthProof { .. },
                event @ (RolloutEvent::Start { .. }
                | RolloutEvent::FenceAcquired { .. }
                | RolloutEvent::HostDeploySucceeded { .. }
                | RolloutEvent::HostDeployFailed { .. }
                | RolloutEvent::AdvanceWave { .. }),
            )
            | (
                RolloutState::Advancing { .. },
                event @ (RolloutEvent::Start { .. }
                | RolloutEvent::FenceAcquired { .. }
                | RolloutEvent::HostDeploySucceeded { .. }
                | RolloutEvent::HostDeployFailed { .. }
                | RolloutEvent::HealthCheckReported { .. }
                | RolloutEvent::WatchdogTimeout { .. }
                | RolloutEvent::WatchdogProbeReported { .. }),
            ) => Err(RolloutError::InvalidTransition {
                state: String::from(self.state.label()),
                event: String::from(event.label()),
            }),

            (
                RolloutState::Completed | RolloutState::AbortedAndRolledBack { .. },
                RolloutEvent::Start { .. }
                | RolloutEvent::FenceAcquired { .. }
                | RolloutEvent::HostDeploySucceeded { .. }
                | RolloutEvent::HostDeployFailed { .. }
                | RolloutEvent::HealthCheckReported { .. }
                | RolloutEvent::WatchdogTimeout { .. }
                | RolloutEvent::WatchdogProbeReported { .. }
                | RolloutEvent::AdvanceWave { .. },
            ) => Err(RolloutError::AlreadyTerminal),
        }
    }

    /// Evaluate a structured `onix-watchdog` probe via
    /// [`evaluate_watchdog_health_gate`] and apply its outcome directly to the
    /// active wave in [`RolloutState::AwaitingHealthProof`].
    ///
    /// - [`WatchdogHealthOutcome::Healthy`]: marks the standard fleet health
    ///   gates (`tailscale`, `onix_creds_agent`, `aspen_vault`, `onix_watchdog`)
    ///   satisfied for `probe.host`, transitioning to [`RolloutState::Advancing`]
    ///   once every host and required gate in the wave is satisfied.
    /// - [`WatchdogHealthOutcome::Degraded`]: holds in
    ///   [`RolloutState::AwaitingHealthProof`] for retry within budget.
    /// - [`WatchdogHealthOutcome::Failed`]: immediately aborts, halts
    ///   subsequent waves, and emits [`RolloutCommand::RollbackHost`] for every
    ///   host in the wave plus [`RolloutCommand::ReleaseFleetFence`].
    pub fn apply_watchdog_probe(
        &mut self,
        event_fence: u64,
        wave_idx: usize,
        probe: &WatchdogHealthProbe,
        policy: &WatchdogGatePolicy,
    ) -> Result<(WatchdogGateEvaluation, Vec<RolloutCommand>), RolloutError> {
        if event_fence < self.active_fence_epoch {
            return Err(RolloutError::StaleFence {
                expected_min: self.active_fence_epoch,
                observed: event_fence,
            });
        }
        if self.state.is_terminal() {
            return Err(RolloutError::AlreadyTerminal);
        }
        let RolloutState::AwaitingHealthProof { wave_idx: cur } = self.state else {
            return Err(RolloutError::InvalidTransition {
                state: String::from(self.state.label()),
                event: String::from("watchdog_probe_reported"),
            });
        };
        if wave_idx != cur {
            return Err(RolloutError::WaveMismatch {
                expected: cur,
                observed: wave_idx,
            });
        }
        let wave = self.wave_ref(cur)?;
        if !wave.hosts.iter().any(|t| t.host == probe.host) {
            return Err(RolloutError::UnknownHostInWave {
                wave_idx: cur,
                host: probe.host.clone(),
            });
        }

        let evaluation = evaluate_watchdog_health_gate(probe, policy);
        self.ratchet_fence(event_fence);

        match evaluation.outcome {
            WatchdogHealthOutcome::Healthy => {
                let required_standard: Vec<HealthGate> = self
                    .wave_ref(cur)?
                    .required_health_gates
                    .iter()
                    .filter(|gate| {
                        matches!(
                            gate,
                            HealthGate::Tailscale
                                | HealthGate::OnixCredsAgent
                                | HealthGate::AspenVault
                                | HealthGate::OnixWatchdog
                        )
                    })
                    .cloned()
                    .collect();
                let passed_entry = self
                    .passed_gates_in_wave
                    .entry(probe.host.clone())
                    .or_default();
                for gate in required_standard {
                    passed_entry.insert(gate);
                }

                let wave = self.wave_ref(cur)?;
                let all_healthy = wave.hosts.iter().all(|target| {
                    self.passed_gates_in_wave
                        .get(&target.host)
                        .is_some_and(|passed| {
                            wave.required_health_gates
                                .iter()
                                .all(|req| passed.contains(req))
                        })
                });
                if all_healthy {
                    self.completed_waves.push(cur);
                    self.state = RolloutState::Advancing {
                        completed_wave: cur,
                    };
                }
                Ok((evaluation, Vec::new()))
            }
            WatchdogHealthOutcome::Degraded => Ok((evaluation, Vec::new())),
            WatchdogHealthOutcome::Failed => {
                let reason =
                    sanitize_reason(&evaluation.summary, "onix-watchdog health gate failed");
                let commands = self.abort_and_rollback_wave(cur, probe.host.clone(), reason);
                Ok((evaluation, commands))
            }
        }
    }

    /// Apply one [`RolloutEvent`] while enforcing live Kiln fleet host-readiness
    /// checks fail-closed BEFORE promoting into any wave.
    ///
    /// Whenever `FenceAcquired` (Wave 0) or `AdvanceWave` (Wave `N+1`) would
    /// deploy onto a host that is missing, offline/stale, paused, draining,
    /// tainted, or fenced by an active Kiln claim, promotion halts fail-closed
    /// before emitting any [`RolloutCommand::DeployHost`], releases the fleet
    /// fence, and transitions to [`RolloutState::AbortedAndRolledBack`].
    pub fn handle_event_with_live_fleet(
        &mut self,
        event: RolloutEvent,
        live_hosts: &[LiveHostGateStatus],
    ) -> Result<Vec<RolloutCommand>, RolloutError> {
        let observed_fence = event.fence();
        if observed_fence < self.active_fence_epoch {
            return Err(RolloutError::StaleFence {
                expected_min: self.active_fence_epoch,
                observed: observed_fence,
            });
        }
        if self.state.is_terminal() {
            return Err(RolloutError::AlreadyTerminal);
        }

        let target_wave = match (&self.state, &event) {
            (RolloutState::Fencing, RolloutEvent::FenceAcquired { .. }) => Some(0usize),
            (RolloutState::Advancing { completed_wave }, RolloutEvent::AdvanceWave { .. }) => {
                let next_wave = completed_wave.saturating_add(1);
                if next_wave < self.plan.waves.len() {
                    Some(next_wave)
                } else {
                    None
                }
            }
            (
                RolloutState::Pending
                | RolloutState::Fencing
                | RolloutState::DeployingWave { .. }
                | RolloutState::AwaitingHealthProof { .. }
                | RolloutState::Advancing { .. }
                | RolloutState::Completed
                | RolloutState::AbortedAndRolledBack { .. },
                RolloutEvent::Start { .. }
                | RolloutEvent::FenceAcquired { .. }
                | RolloutEvent::HostDeploySucceeded { .. }
                | RolloutEvent::HostDeployFailed { .. }
                | RolloutEvent::HealthCheckReported { .. }
                | RolloutEvent::WatchdogTimeout { .. }
                | RolloutEvent::WatchdogProbeReported { .. }
                | RolloutEvent::AdvanceWave { .. }
                | RolloutEvent::Abort { .. },
            ) => None,
        };

        if let Some(wave_idx) = target_wave
            && let Some((blocked_host, reason)) = self.find_blocked_live_host(wave_idx, live_hosts)
        {
            self.ratchet_fence(observed_fence);
            self.deployed_hosts_in_wave.clear();
            self.passed_gates_in_wave.clear();
            self.state = RolloutState::AbortedAndRolledBack {
                failed_wave: wave_idx,
                failed_host: blocked_host,
                reason,
            };
            return Ok(vec![RolloutCommand::ReleaseFleetFence {
                rollout_id: self.plan.rollout_id.clone(),
                fence_epoch: self.active_fence_epoch,
            }]);
        }

        self.handle_event(event)
    }

    fn find_blocked_live_host(
        &self,
        wave_idx: usize,
        live_hosts: &[LiveHostGateStatus],
    ) -> Option<(String, String)> {
        let wave = self.plan.waves.get(wave_idx)?;
        for target in &wave.hosts {
            match live_hosts.iter().find(|entry| entry.host == target.host) {
                None => {
                    let reason = sanitize_reason(
                        &format!(
                            "live fleet gate blocked wave {wave_idx} (`{}`): host `{}` not present in live fleet snapshot",
                            wave.name, target.host
                        ),
                        "live fleet gate blocked host",
                    );
                    return Some((target.host.clone(), reason));
                }
                Some(status) if !status.is_promotable() => {
                    let reason = sanitize_reason(
                        &format!(
                            "live fleet gate blocked wave {wave_idx} (`{}`): host `{}` is not promotable ({})",
                            wave.name,
                            target.host,
                            status.blocking_summary()
                        ),
                        "live fleet gate blocked host",
                    );
                    return Some((target.host.clone(), reason));
                }
                Some(_) => {}
            }
        }
        None
    }

    fn ratchet_fence(&mut self, event_fence: u64) {
        if event_fence > self.active_fence_epoch {
            self.active_fence_epoch = event_fence;
        }
    }

    fn wave_ref(&self, wave_idx: usize) -> Result<&RolloutWave, RolloutError> {
        self.plan
            .waves
            .get(wave_idx)
            .ok_or(RolloutError::WaveMismatch {
                expected: self.plan.waves.len(),
                observed: wave_idx,
            })
    }

    fn enter_deploy_wave(&mut self, wave_idx: usize) -> Result<Vec<RolloutCommand>, RolloutError> {
        let wave = self.wave_ref(wave_idx)?;
        let commands: Vec<RolloutCommand> = wave
            .hosts
            .iter()
            .map(|target| RolloutCommand::DeployHost {
                rollout_id: self.plan.rollout_id.clone(),
                wave_idx,
                host: target.host.clone(),
                commit_sha: self.plan.commit_sha.clone(),
                fence_epoch: self.active_fence_epoch,
            })
            .collect();
        self.deployed_hosts_in_wave.clear();
        self.passed_gates_in_wave.clear();
        self.state = RolloutState::DeployingWave { wave_idx };
        Ok(commands)
    }

    fn build_verify_commands(&self, wave_idx: usize) -> Result<Vec<RolloutCommand>, RolloutError> {
        let wave = self.wave_ref(wave_idx)?;
        Ok(wave
            .hosts
            .iter()
            .map(|target| RolloutCommand::VerifyHealthGates {
                rollout_id: self.plan.rollout_id.clone(),
                wave_idx,
                host: target.host.clone(),
                gates: wave.required_health_gates.clone(),
                watchdog_timeout_ms: wave.watchdog_timeout_ms,
            })
            .collect())
    }

    fn abort_and_rollback_wave(
        &mut self,
        failed_wave: usize,
        failed_host: String,
        reason: String,
    ) -> Vec<RolloutCommand> {
        let mut commands = Vec::new();
        if let Some(wave) = self.plan.waves.get(failed_wave) {
            for target in &wave.hosts {
                self.rolled_back_hosts.push(target.host.clone());
                commands.push(RolloutCommand::RollbackHost {
                    host: target.host.clone(),
                    target_generation: target.previous_generation.clone(),
                });
            }
        }
        commands.push(RolloutCommand::ReleaseFleetFence {
            rollout_id: self.plan.rollout_id.clone(),
            fence_epoch: self.active_fence_epoch,
        });
        self.state = RolloutState::AbortedAndRolledBack {
            failed_wave,
            failed_host,
            reason,
        };
        commands
    }
}

fn sanitize_reason(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::from(fallback);
    }
    if bounded_line(trimmed, MAX_ROLLOUT_REASON_BYTES) {
        return String::from(trimmed);
    }
    let mut clean = String::new();
    for ch in trimmed
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
    {
        if clean.len().saturating_add(ch.len_utf8()) > MAX_ROLLOUT_REASON_BYTES {
            break;
        }
        clean.push(ch);
    }
    if clean.trim().is_empty() {
        String::from(fallback)
    } else {
        clean
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    use super::{
        CanaryRolloutMachine, HealthGate, RolloutCommand, RolloutError, RolloutEvent,
        RolloutHostTarget, RolloutPlan, RolloutState, RolloutWave,
    };

    fn fleet_three_wave_plan() -> RolloutPlan {
        RolloutPlan {
            rollout_id: String::from("wave26-topology-001"),
            commit_sha: String::from("0123456789abcdef"),
            fence_epoch: 10,
            waves: vec![
                RolloutWave {
                    name: String::from("wave-0-canary"),
                    hosts: vec![RolloutHostTarget {
                        host: String::from("aspen2"),
                        previous_generation: String::from("gen-412-aspen2"),
                    }],
                    required_health_gates: HealthGate::standard_fleet_gates(),
                    watchdog_timeout_ms: 60_000,
                },
                RolloutWave {
                    name: String::from("wave-1-core"),
                    hosts: vec![RolloutHostTarget {
                        host: String::from("aspen1"),
                        previous_generation: String::from("gen-509-aspen1"),
                    }],
                    required_health_gates: HealthGate::standard_fleet_gates(),
                    watchdog_timeout_ms: 60_000,
                },
                RolloutWave {
                    name: String::from("wave-2-arm64"),
                    hosts: vec![RolloutHostTarget {
                        host: String::from("britton-mac-pro"),
                        previous_generation: String::from("gen-204-macpro"),
                    }],
                    required_health_gates: HealthGate::standard_fleet_gates(),
                    watchdog_timeout_ms: 90_000,
                },
            ],
        }
    }

    fn round_trip_wal(machine: &CanaryRolloutMachine) -> CanaryRolloutMachine {
        let json = serde_json::to_string(machine).unwrap_or_else(|e| unreachable!("{e:?}"));
        let decoded: CanaryRolloutMachine =
            serde_json::from_str(&json).unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(&decoded, machine);
        decoded
    }

    #[test]
    fn happy_path_three_wave_fleet_rollout_completes_with_wal_persistence() {
        let mut fsm = CanaryRolloutMachine::new(fleet_three_wave_plan())
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(fsm.state(), &RolloutState::Pending);
        fsm = round_trip_wal(&fsm);

        // Pending -> Fencing
        let cmds = fsm
            .handle_event(RolloutEvent::Start { event_fence: 10 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(fsm.state(), &RolloutState::Fencing);
        assert_eq!(
            cmds,
            vec![RolloutCommand::AcquireFleetFence {
                rollout_id: String::from("wave26-topology-001"),
                hosts: vec![
                    String::from("aspen2"),
                    String::from("aspen1"),
                    String::from("britton-mac-pro"),
                ],
                min_fence_epoch: 10,
            }]
        );
        fsm = round_trip_wal(&fsm);

        // Fencing -> DeployingWave(0) (aspen2 canary)
        let cmds = fsm
            .handle_event(RolloutEvent::FenceAcquired { event_fence: 11 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(fsm.active_fence_epoch(), 11);
        assert_eq!(fsm.state(), &RolloutState::DeployingWave { wave_idx: 0 });
        assert_eq!(
            cmds,
            vec![RolloutCommand::DeployHost {
                rollout_id: String::from("wave26-topology-001"),
                wave_idx: 0,
                host: String::from("aspen2"),
                commit_sha: String::from("0123456789abcdef"),
                fence_epoch: 11,
            }]
        );

        let expected_hosts = ["aspen2", "aspen1", "britton-mac-pro"];
        for (wave_idx, host) in expected_hosts.into_iter().enumerate() {
            fsm = round_trip_wal(&fsm);
            assert_eq!(fsm.state(), &RolloutState::DeployingWave { wave_idx });

            // Host deploy succeeds -> AwaitingHealthProof(wave_idx)
            let cmds = fsm
                .handle_event(RolloutEvent::HostDeploySucceeded {
                    event_fence: 11,
                    wave_idx,
                    host: String::from(host),
                })
                .unwrap_or_else(|e| unreachable!("{e:?}"));
            assert_eq!(fsm.state(), &RolloutState::AwaitingHealthProof { wave_idx });
            assert_eq!(cmds.len(), 1);
            assert!(matches!(
                cmds.first(),
                Some(RolloutCommand::VerifyHealthGates { host: h, .. }) if h == host
            ));
            fsm = round_trip_wal(&fsm);

            // Report all 4 health gates: Tailscale, onix-creds-agent, aspen-vault, onix-watchdog.
            let gates = HealthGate::standard_fleet_gates();
            for (g_idx, gate) in gates.iter().enumerate() {
                let cmds = fsm
                    .handle_event(RolloutEvent::HealthCheckReported {
                        event_fence: 11,
                        wave_idx,
                        host: String::from(host),
                        gate: gate.clone(),
                        healthy: true,
                        detail: None,
                    })
                    .unwrap_or_else(|e| unreachable!("{e:?}"));
                assert!(cmds.is_empty());
                if g_idx < 3 {
                    assert_eq!(fsm.state(), &RolloutState::AwaitingHealthProof { wave_idx });
                } else {
                    assert_eq!(
                        fsm.state(),
                        &RolloutState::Advancing {
                            completed_wave: wave_idx,
                        }
                    );
                }
            }
            fsm = round_trip_wal(&fsm);

            // AdvanceWave moves to next wave or Completed.
            let cmds = fsm
                .handle_event(RolloutEvent::AdvanceWave { event_fence: 11 })
                .unwrap_or_else(|e| unreachable!("{e:?}"));
            if let Some(next_host) = expected_hosts.get(wave_idx.saturating_add(1)) {
                assert_eq!(
                    fsm.state(),
                    &RolloutState::DeployingWave {
                        wave_idx: wave_idx.saturating_add(1),
                    }
                );
                assert_eq!(
                    cmds,
                    vec![RolloutCommand::DeployHost {
                        rollout_id: String::from("wave26-topology-001"),
                        wave_idx: wave_idx.saturating_add(1),
                        host: String::from(*next_host),
                        commit_sha: String::from("0123456789abcdef"),
                        fence_epoch: 11,
                    }]
                );
            } else {
                assert_eq!(fsm.state(), &RolloutState::Completed);
                assert_eq!(
                    cmds,
                    vec![RolloutCommand::ReleaseFleetFence {
                        rollout_id: String::from("wave26-topology-001"),
                        fence_epoch: 11,
                    }]
                );
            }
        }

        assert_eq!(fsm.completed_waves, vec![0, 1, 2]);
        assert!(fsm.rolled_back_hosts.is_empty());
        fsm = round_trip_wal(&fsm);
        assert_eq!(
            fsm.handle_event(RolloutEvent::AdvanceWave { event_fence: 11 }),
            Err(RolloutError::AlreadyTerminal)
        );
    }

    #[test]
    fn canary_health_failure_on_aspen2_halts_before_aspen1_and_mac_pro_and_emits_rollback() {
        let mut fsm = CanaryRolloutMachine::new(fleet_three_wave_plan())
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let mut all_deployed_hosts: Vec<String> = Vec::new();

        let _ = fsm
            .handle_event(RolloutEvent::Start { event_fence: 10 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let cmds = fsm
            .handle_event(RolloutEvent::FenceAcquired { event_fence: 10 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        for cmd in &cmds {
            if let RolloutCommand::DeployHost { host, .. } = cmd {
                all_deployed_hosts.push(host.clone());
            }
        }
        let _ = fsm
            .handle_event(RolloutEvent::HostDeploySucceeded {
                event_fence: 10,
                wave_idx: 0,
                host: String::from("aspen2"),
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Tailscale passes, then aspen-vault FAILS on canary aspen2!
        let _ = fsm
            .handle_event(RolloutEvent::HealthCheckReported {
                event_fence: 10,
                wave_idx: 0,
                host: String::from("aspen2"),
                gate: HealthGate::Tailscale,
                healthy: true,
                detail: None,
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        let rollback_cmds = fsm
            .handle_event(RolloutEvent::HealthCheckReported {
                event_fence: 10,
                wave_idx: 0,
                host: String::from("aspen2"),
                gate: HealthGate::AspenVault,
                healthy: false,
                detail: Some(String::from("vault sealed after switch")),
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Immediately halted and emitted RollbackHost(aspen2) + ReleaseFleetFence.
        assert_eq!(
            rollback_cmds,
            vec![
                RolloutCommand::RollbackHost {
                    host: String::from("aspen2"),
                    target_generation: String::from("gen-412-aspen2"),
                },
                RolloutCommand::ReleaseFleetFence {
                    rollout_id: String::from("wave26-topology-001"),
                    fence_epoch: 10,
                },
            ]
        );
        assert_eq!(
            fsm.state(),
            &RolloutState::AbortedAndRolledBack {
                failed_wave: 0,
                failed_host: String::from("aspen2"),
                reason: String::from("health gate `aspen-vault` failed: vault sealed after switch"),
            }
        );

        // NEVER touched aspen1 or britton-mac-pro!
        assert_eq!(all_deployed_hosts, vec![String::from("aspen2")]);
        assert!(fsm.completed_waves.is_empty());
        assert_eq!(fsm.rolled_back_hosts, vec![String::from("aspen2")]);

        // Subsequent advance attempts are rejected fail-closed.
        assert_eq!(
            fsm.handle_event(RolloutEvent::AdvanceWave { event_fence: 10 }),
            Err(RolloutError::AlreadyTerminal)
        );
        let _ = round_trip_wal(&fsm);
    }

    #[test]
    fn watchdog_timeout_in_canary_wave_immediately_aborts_and_rolls_back() {
        let mut fsm = CanaryRolloutMachine::new(fleet_three_wave_plan())
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::Start { event_fence: 10 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::FenceAcquired { event_fence: 10 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::HostDeploySucceeded {
                event_fence: 10,
                wave_idx: 0,
                host: String::from("aspen2"),
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        let cmds = fsm
            .handle_event(RolloutEvent::WatchdogTimeout {
                event_fence: 10,
                wave_idx: 0,
                host: String::from("aspen2"),
                elapsed_ms: 61_500,
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        assert_eq!(
            cmds,
            vec![
                RolloutCommand::RollbackHost {
                    host: String::from("aspen2"),
                    target_generation: String::from("gen-412-aspen2"),
                },
                RolloutCommand::ReleaseFleetFence {
                    rollout_id: String::from("wave26-topology-001"),
                    fence_epoch: 10,
                },
            ]
        );
        assert!(matches!(
            fsm.state(),
            RolloutState::AbortedAndRolledBack {
                failed_wave: 0,
                failed_host,
                ..
            } if failed_host == "aspen2"
        ));
    }

    #[test]
    fn stale_kiln_fence_epoch_rejected_fail_closed_without_mutating_state() {
        let mut fsm = CanaryRolloutMachine::new(fleet_three_wave_plan())
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Event fence below plan.fence_epoch (9 < 10) rejected!
        assert_eq!(
            fsm.handle_event(RolloutEvent::Start { event_fence: 9 }),
            Err(RolloutError::StaleFence {
                expected_min: 10,
                observed: 9,
            })
        );
        assert_eq!(fsm.state(), &RolloutState::Pending);

        // Advance fence watermark to 15 on Start, then 14 is rejected as stale!
        let _ = fsm
            .handle_event(RolloutEvent::Start { event_fence: 15 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(fsm.active_fence_epoch(), 15);
        assert_eq!(
            fsm.handle_event(RolloutEvent::FenceAcquired { event_fence: 14 }),
            Err(RolloutError::StaleFence {
                expected_min: 15,
                observed: 14,
            })
        );
        assert_eq!(fsm.state(), &RolloutState::Fencing);
    }

    #[test]
    fn invalid_plans_and_unknown_json_fields_rejected_fail_closed() {
        // Empty waves rejected.
        let mut empty_waves = fleet_three_wave_plan();
        empty_waves.waves.clear();
        assert_eq!(
            CanaryRolloutMachine::new(empty_waves),
            Err(RolloutError::EmptyWaves)
        );

        // Duplicate host across waves rejected.
        let mut dup_host = fleet_three_wave_plan();
        if let Some(wave2) = dup_host.waves.get_mut(2) {
            wave2.hosts.push(RolloutHostTarget {
                host: String::from("aspen2"),
                previous_generation: String::from("gen-999"),
            });
        }
        assert_eq!(
            CanaryRolloutMachine::new(dup_host),
            Err(RolloutError::DuplicateHost {
                host: String::from("aspen2"),
            })
        );

        // Wave without health gates rejected.
        let mut no_gates = fleet_three_wave_plan();
        if let Some(wave1) = no_gates.waves.get_mut(1) {
            wave1.required_health_gates.clear();
        }
        assert_eq!(
            CanaryRolloutMachine::new(no_gates),
            Err(RolloutError::MissingHealthGates { wave_idx: 1 })
        );

        // Empty hosts in a wave rejected.
        let mut empty_hosts = fleet_three_wave_plan();
        if let Some(wave0) = empty_hosts.waves.get_mut(0) {
            wave0.hosts.clear();
        }
        assert_eq!(
            CanaryRolloutMachine::new(empty_hosts),
            Err(RolloutError::EmptyWaveHosts { wave_idx: 0 })
        );

        // Zero fence_epoch rejected.
        let mut zero_fence = fleet_three_wave_plan();
        zero_fence.fence_epoch = 0;
        assert_eq!(
            CanaryRolloutMachine::new(zero_fence),
            Err(RolloutError::InvalidFenceEpoch)
        );

        // Unknown JSON field rejected by #[serde(deny_unknown_fields)].
        let bad_plan_json =
            r#"{"rollout_id":"r","commit_sha":"s","waves":[],"fence_epoch":1,"bogus":true}"#;
        assert!(serde_json::from_str::<RolloutPlan>(bad_plan_json).is_err());

        let bad_state_json = r#"{"deploying_wave":{"wave_idx":0,"bogus":123}}"#;
        assert!(serde_json::from_str::<RolloutState>(bad_state_json).is_err());

        let bad_unit_state_json = r#"{"pending":{"bogus":123}}"#;
        assert!(serde_json::from_str::<RolloutState>(bad_unit_state_json).is_err());
    }

    #[test]
    fn multi_host_wave_failure_rolls_back_entire_wave_and_preserves_invariants() {
        let plan = RolloutPlan {
            rollout_id: String::from("wave26-multi-host"),
            commit_sha: String::from("abcdef0123456789"),
            fence_epoch: 5,
            waves: vec![
                RolloutWave {
                    name: String::from("wave-0-pair"),
                    hosts: vec![
                        RolloutHostTarget {
                            host: String::from("aspen1"),
                            previous_generation: String::from("gen-101"),
                        },
                        RolloutHostTarget {
                            host: String::from("aspen2"),
                            previous_generation: String::from("gen-202"),
                        },
                    ],
                    required_health_gates: vec![HealthGate::Tailscale, HealthGate::OnixWatchdog],
                    watchdog_timeout_ms: 30_000,
                },
                RolloutWave {
                    name: String::from("wave-1-mac"),
                    hosts: vec![RolloutHostTarget {
                        host: String::from("britton-mac-pro"),
                        previous_generation: String::from("gen-303"),
                    }],
                    required_health_gates: vec![HealthGate::Tailscale],
                    watchdog_timeout_ms: 30_000,
                },
            ],
        };

        let mut fsm = CanaryRolloutMachine::new(plan).unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::Start { event_fence: 5 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let cmds = fsm
            .handle_event(RolloutEvent::FenceAcquired { event_fence: 5 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(cmds.len(), 2);

        // Wrong wave or unknown host rejected without mutating state.
        assert_eq!(
            fsm.handle_event(RolloutEvent::HostDeploySucceeded {
                event_fence: 5,
                wave_idx: 1,
                host: String::from("britton-mac-pro"),
            }),
            Err(RolloutError::WaveMismatch {
                expected: 0,
                observed: 1,
            })
        );
        assert_eq!(
            fsm.handle_event(RolloutEvent::HostDeploySucceeded {
                event_fence: 5,
                wave_idx: 0,
                host: String::from("unknown-host"),
            }),
            Err(RolloutError::UnknownHostInWave {
                wave_idx: 0,
                host: String::from("unknown-host"),
            })
        );
        assert_eq!(fsm.state(), &RolloutState::DeployingWave { wave_idx: 0 });

        // First host succeeds -> stays in DeployingWave(0).
        let cmds = fsm
            .handle_event(RolloutEvent::HostDeploySucceeded {
                event_fence: 5,
                wave_idx: 0,
                host: String::from("aspen1"),
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(cmds.is_empty());
        assert_eq!(fsm.state(), &RolloutState::DeployingWave { wave_idx: 0 });

        // Second host fails deploy -> rolls back BOTH aspen1 and aspen2, never touches britton-mac-pro.
        let rollback = fsm
            .handle_event(RolloutEvent::HostDeployFailed {
                event_fence: 5,
                wave_idx: 0,
                host: String::from("aspen2"),
                reason: String::from("switch-to-configuration exited 1"),
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            rollback,
            vec![
                RolloutCommand::RollbackHost {
                    host: String::from("aspen1"),
                    target_generation: String::from("gen-101"),
                },
                RolloutCommand::RollbackHost {
                    host: String::from("aspen2"),
                    target_generation: String::from("gen-202"),
                },
                RolloutCommand::ReleaseFleetFence {
                    rollout_id: String::from("wave26-multi-host"),
                    fence_epoch: 5,
                },
            ]
        );
        assert_eq!(
            fsm.rolled_back_hosts,
            vec![String::from("aspen1"), String::from("aspen2")]
        );
        assert_eq!(
            fsm.state(),
            &RolloutState::AbortedAndRolledBack {
                failed_wave: 0,
                failed_host: String::from("aspen2"),
                reason: String::from("switch-to-configuration exited 1"),
            }
        );
    }

    #[test]
    fn unexpected_health_gate_and_invalid_transitions_rejected_without_state_change() {
        let mut fsm = CanaryRolloutMachine::new(fleet_three_wave_plan())
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Cannot FenceAcquired before Start.
        assert!(matches!(
            fsm.handle_event(RolloutEvent::FenceAcquired { event_fence: 10 }),
            Err(RolloutError::InvalidTransition { .. })
        ));
        assert_eq!(fsm.state(), &RolloutState::Pending);

        let _ = fsm
            .handle_event(RolloutEvent::Start { event_fence: 10 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::FenceAcquired { event_fence: 10 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::HostDeploySucceeded {
                event_fence: 10,
                wave_idx: 0,
                host: String::from("aspen2"),
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Unregistered custom health gate rejected without altering state.
        let bad_gate = HealthGate::Custom {
            name: String::from("unregistered-check"),
        };
        assert_eq!(
            fsm.handle_event(RolloutEvent::HealthCheckReported {
                event_fence: 10,
                wave_idx: 0,
                host: String::from("aspen2"),
                gate: bad_gate.clone(),
                healthy: true,
                detail: None,
            }),
            Err(RolloutError::UnexpectedHealthGate {
                wave_idx: 0,
                gate: bad_gate,
            })
        );
        assert_eq!(
            fsm.state(),
            &RolloutState::AwaitingHealthProof { wave_idx: 0 }
        );
    }

    #[test]
    fn watchdog_probe_healthy_degraded_retry_and_rollback_transitions() {
        use super::{
            WatchdogGatePolicy, WatchdogHealthOutcome, WatchdogHealthProbe, WatchdogRolloutAction,
        };

        let mut fsm = CanaryRolloutMachine::new(fleet_three_wave_plan())
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::Start { event_fence: 10 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::FenceAcquired { event_fence: 10 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::HostDeploySucceeded {
                event_fence: 10,
                wave_idx: 0,
                host: String::from("aspen2"),
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        let policy = WatchdogGatePolicy {
            max_probe_age_secs: 60,
            expected_generation_digest: Some(String::from("sha256:gen413")),
            max_degraded_retries: 2,
        };

        // 1. Transient degraded probe (attempt 0 < 2) holds in AwaitingHealthProof.
        let degraded = WatchdogHealthProbe {
            host: String::from("aspen2"),
            systemd_units_active: false,
            failed_units: vec![String::from("onix-creds-agent.service")],
            creds_agent_healthy: false,
            vault_unsealed: true,
            tailscale_reachable: true,
            generation_digest: Some(String::from("sha256:gen413")),
            expected_generation_digest: None,
            probe_age_secs: 5,
            max_probe_age_secs: None,
            retry_attempt: 0,
        };
        let (eval_deg, cmds_deg) = fsm
            .apply_watchdog_probe(11, 0, &degraded, &policy)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(eval_deg.outcome, WatchdogHealthOutcome::Degraded);
        assert_eq!(
            eval_deg.action,
            WatchdogRolloutAction::HoldAndRetry {
                next_attempt: 1,
                remaining_retries: 1,
            }
        );
        assert!(cmds_deg.is_empty());
        assert_eq!(
            fsm.state(),
            &RolloutState::AwaitingHealthProof { wave_idx: 0 }
        );

        // 2. Subsequent healthy probe satisfies all standard gates and transitions to Advancing(0).
        let healthy = WatchdogHealthProbe {
            host: String::from("aspen2"),
            systemd_units_active: true,
            failed_units: vec![],
            creds_agent_healthy: true,
            vault_unsealed: true,
            tailscale_reachable: true,
            generation_digest: Some(String::from("sha256:gen413")),
            expected_generation_digest: None,
            probe_age_secs: 6,
            max_probe_age_secs: None,
            retry_attempt: 1,
        };
        let (eval_ok, cmds_ok) = fsm
            .apply_watchdog_probe(12, 0, &healthy, &policy)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(eval_ok.outcome, WatchdogHealthOutcome::Healthy);
        assert_eq!(eval_ok.action, WatchdogRolloutAction::AdvanceNextWave);
        assert!(cmds_ok.is_empty());
        assert_eq!(fsm.state(), &RolloutState::Advancing { completed_wave: 0 });
        assert_eq!(fsm.completed_waves, vec![0]);

        // 3. Advance into wave 1 (aspen1) and test stale probe -> immediate AutoRollback!
        let _ = fsm
            .handle_event(RolloutEvent::AdvanceWave { event_fence: 12 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::HostDeploySucceeded {
                event_fence: 12,
                wave_idx: 1,
                host: String::from("aspen1"),
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        let stale = WatchdogHealthProbe {
            host: String::from("aspen1"),
            systemd_units_active: true,
            failed_units: vec![],
            creds_agent_healthy: true,
            vault_unsealed: true,
            tailscale_reachable: true,
            generation_digest: Some(String::from("sha256:gen413")),
            expected_generation_digest: None,
            probe_age_secs: 90,
            max_probe_age_secs: None,
            retry_attempt: 0,
        };
        let (eval_stale, rollback_cmds) = fsm
            .apply_watchdog_probe(13, 1, &stale, &policy)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(eval_stale.outcome, WatchdogHealthOutcome::Failed);
        assert_eq!(eval_stale.action, WatchdogRolloutAction::AutoRollback);
        assert_eq!(
            rollback_cmds,
            vec![
                RolloutCommand::RollbackHost {
                    host: String::from("aspen1"),
                    target_generation: String::from("gen-509-aspen1"),
                },
                RolloutCommand::ReleaseFleetFence {
                    rollout_id: String::from("wave26-topology-001"),
                    fence_epoch: 13,
                },
            ]
        );
        assert!(matches!(
            fsm.state(),
            RolloutState::AbortedAndRolledBack {
                failed_wave: 1,
                failed_host,
                reason,
            } if failed_host == "aspen1" && reason.contains("stale watchdog probe")
        ));
    }

    #[test]
    fn watchdog_digest_mismatch_triggers_auto_rollback_via_rollout_event() {
        use super::{WatchdogGatePolicy, WatchdogHealthProbe};

        let mut fsm = CanaryRolloutMachine::new(fleet_three_wave_plan())
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::Start { event_fence: 10 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::FenceAcquired { event_fence: 10 })
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event(RolloutEvent::HostDeploySucceeded {
                event_fence: 10,
                wave_idx: 0,
                host: String::from("aspen2"),
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        let mismatch_cmds = fsm
            .handle_event(RolloutEvent::WatchdogProbeReported {
                event_fence: 11,
                wave_idx: 0,
                probe: WatchdogHealthProbe {
                    host: String::from("aspen2"),
                    systemd_units_active: true,
                    failed_units: vec![],
                    creds_agent_healthy: true,
                    vault_unsealed: true,
                    tailscale_reachable: true,
                    generation_digest: Some(String::from("sha256:old-gen")),
                    expected_generation_digest: None,
                    probe_age_secs: 2,
                    max_probe_age_secs: None,
                    retry_attempt: 0,
                },
                policy: Some(WatchdogGatePolicy {
                    max_probe_age_secs: 60,
                    expected_generation_digest: Some(String::from("sha256:new-gen")),
                    max_degraded_retries: 2,
                }),
            })
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        assert_eq!(
            mismatch_cmds,
            vec![
                RolloutCommand::RollbackHost {
                    host: String::from("aspen2"),
                    target_generation: String::from("gen-412-aspen2"),
                },
                RolloutCommand::ReleaseFleetFence {
                    rollout_id: String::from("wave26-topology-001"),
                    fence_epoch: 11,
                },
            ]
        );
        assert!(matches!(
            fsm.state(),
            RolloutState::AbortedAndRolledBack {
                failed_wave: 0,
                failed_host,
                reason,
            } if failed_host == "aspen2" && reason.contains("generation_digest mismatch")
        ));
    }

    #[test]
    fn live_fleet_gate_blocks_paused_or_fenced_host_before_promoting_wave() {
        use super::{LiveHostGateStatus, WatchdogGatePolicy, WatchdogHealthProbe};

        let live_hosts = vec![
            LiveHostGateStatus {
                host: String::from("aspen2"),
                known_in_fleet: true,
                online: true,
                paused: false,
                draining: false,
                tainted: false,
                fenced: false,
                blocking_reasons: vec![],
            },
            LiveHostGateStatus {
                host: String::from("aspen1"),
                known_in_fleet: true,
                online: true,
                paused: true,
                draining: false,
                tainted: false,
                fenced: false,
                blocking_reasons: vec![String::from("maintenance pause")],
            },
            LiveHostGateStatus {
                host: String::from("britton-mac-pro"),
                known_in_fleet: true,
                online: true,
                paused: false,
                draining: false,
                tainted: false,
                fenced: false,
                blocking_reasons: vec![],
            },
        ];

        let mut fsm = CanaryRolloutMachine::new(fleet_three_wave_plan())
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .handle_event_with_live_fleet(RolloutEvent::Start { event_fence: 10 }, &live_hosts)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let wave0_cmds = fsm
            .handle_event_with_live_fleet(
                RolloutEvent::FenceAcquired { event_fence: 10 },
                &live_hosts,
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(matches!(
            wave0_cmds.first(),
            Some(RolloutCommand::DeployHost { host, .. }) if host == "aspen2"
        ));
        let _ = fsm
            .handle_event_with_live_fleet(
                RolloutEvent::HostDeploySucceeded {
                    event_fence: 10,
                    wave_idx: 0,
                    host: String::from("aspen2"),
                },
                &live_hosts,
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let _ = fsm
            .apply_watchdog_probe(
                10,
                0,
                &WatchdogHealthProbe {
                    host: String::from("aspen2"),
                    systemd_units_active: true,
                    failed_units: vec![],
                    creds_agent_healthy: true,
                    vault_unsealed: true,
                    tailscale_reachable: true,
                    generation_digest: Some(String::from("sha256:gen413")),
                    expected_generation_digest: None,
                    probe_age_secs: 3,
                    max_probe_age_secs: None,
                    retry_attempt: 0,
                },
                &WatchdogGatePolicy::default(),
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(fsm.state(), &RolloutState::Advancing { completed_wave: 0 });

        // Attempting to promote into Wave 1 (aspen1 is paused!) halts fail-closed BEFORE DeployHost.
        let blocked_cmds = fsm
            .handle_event_with_live_fleet(
                RolloutEvent::AdvanceWave { event_fence: 10 },
                &live_hosts,
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            blocked_cmds,
            vec![RolloutCommand::ReleaseFleetFence {
                rollout_id: String::from("wave26-topology-001"),
                fence_epoch: 10,
            }]
        );
        assert!(fsm.rolled_back_hosts.is_empty());
        assert!(matches!(
            fsm.state(),
            RolloutState::AbortedAndRolledBack {
                failed_wave: 1,
                failed_host,
                reason,
            } if failed_host == "aspen1" && reason.contains("paused")
        ));
    }
}
