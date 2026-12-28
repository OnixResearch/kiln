//! Bounded, config-gated autonomous speculative-build & watchdog-probe
//! reconciliation loop inside [`super::Dispatcher`].
//!
//! Reuses Wave 30's live Kiln fleet hydration (`POST /v1/fleet/speculative-plan`
//! and `POST /v1/fleet/canary-plan` with `use_live_fleet: true`) in-process via
//! [`crate::api::Service::route_with_principal`] so:
//! - New target revisions trigger exactly one deterministic multi-arch
//!   speculative build plan (`x86_64-linux`, `aarch64-linux`) while duplicate
//!   ticks on the same revision are clean no-ops.
//! - Paused, offline, draining, tainted, or Kiln-claim-fenced hosts are excluded
//!   from speculative builder assignment and halt canary promotion fail-closed.
//! - Reported `onix-watchdog` probes are evaluated fail-closed through
//!   [`kiln_fleet_core::canary_rollout::evaluate_watchdog_health_gate`] to emit
//!   deterministic `AdvanceNextWave` / `HoldAndRetry` / `AutoRollback` actions.

/// Hard bound on retained recent watchdog health-gate evaluation records.
pub const MAX_RETAINED_ROLLOUT_EVALUATIONS: usize = 64;

/// Hard bound on retained recent speculative work-admission tickets and
/// per-`(repo, commit_sha, arch)` deduplication ring keys.
pub const MAX_ADMITTED_SPECULATIVE_TICKETS: usize = 128;

/// Default repository identifier when none is explicitly provided in a tick input.
const DEFAULT_AUTONOMOUS_ROLLOUT_REPO: &str = "onixcomputer/onix-core";

/// Default Fleet work priority (`1..=255`) for admitted speculative build tickets.
const DEFAULT_SPECULATIVE_WORK_PRIORITY: u8 =
    kiln_fleet_core::wire_types::DEFAULT_OPERATOR_WORK_PRIORITY;

/// Bounded attempt budget (`1..=10`) for admitted speculative build tickets.
const DEFAULT_SPECULATIVE_WORK_BUDGET_ATTEMPTS: u32 = 1;

/// Execution mode for [`SpeculativeWorkAdmissionBridge`], re-exported from
/// `#![no_std]` [`kiln_fleet_core::live_policy::SpeculativeAdmissionMode`].
///
/// Defaults fail-closed to [`SpeculativeAdmissionMode::DryRunPlanOnly`] so
/// autonomous speculative build planning produces deterministic ticket plans
/// with zero Fleet work-queue mutations unless explicitly opted in.
pub use crate::gateway::core::{
    ROLLOUT_TRANSITION_RING_CAPACITY, RolloutLoopSnapshot, RolloutTransitionEvent,
    RolloutTransitionKind,
};
pub use kiln_fleet_core::live_policy::SpeculativeAdmissionMode;

/// Deterministic, per-`(repo, commit_sha, arch)` Fleet work-admission ticket
/// derived from a multi-arch [`kiln_fleet_core::speculative_build::SpeculativeBuildPlan`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SpeculativeWorkTicket {
    /// Canonical deduplication key: `"<repo>:<commit_sha>:<arch>"`.
    pub ticket_key: String,
    /// Repository slug (`<owner>/<repo>`).
    pub repo: String,
    /// Target commit revision (validated bounded non-empty text).
    pub commit_sha: kiln_types::BoundedText,
    /// Target CPU/OS architecture (`x86_64-linux` or `aarch64-linux`).
    pub arch: kiln_fleet_core::speculative_build::TargetArch,
    /// Primary healthy, unfenced, unpaused builder selected for `arch`.
    pub assigned_builder: String,
    /// Primary deterministic Nix flake attribute for this arch's speculative closure.
    pub target_attr: String,
    /// Deterministic Nix flake attributes for EVERY target host in this arch group
    /// (sorted, deduplicated, never silently dropping non-primary hosts).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_attrs: Vec<String>,
    /// Sorted, deduplicated Iroh/transport endpoints of scheduled builders for `arch`.
    pub iroh_peers: Vec<String>,
    /// Sorted, deduplicated fleet hosts covered by this arch ticket.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_hosts: Vec<String>,
    /// True when produced in [`SpeculativeAdmissionMode::DryRunPlanOnly`].
    pub dry_run: bool,
    /// True when durably admitted into `Service`'s Fleet work queue.
    pub admitted: bool,
    /// True when skipped because `ticket_key` was already present in the
    /// bounded deduplication ring (or already admitted in `Service`).
    pub dedup_skipped: bool,
    /// Fleet work item ID returned by `POST /v1/work/admit`, if submitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    /// Fail-closed admission error recorded when `AdmitToFleetWork` failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_error: Option<String>,
}

impl SpeculativeWorkTicket {
    /// Deterministic list of all Nix flake attributes covered by this ticket.
    /// Falls back to `[self.target_attr]` for legacy deserialized tickets whose
    /// `target_attrs` is empty.
    #[must_use]
    pub fn effective_target_attrs(&self) -> Vec<&str> {
        if self.target_attrs.is_empty() {
            vec![self.target_attr.as_str()]
        } else {
            self.target_attrs.iter().map(String::as_str).collect()
        }
    }
}

/// Bridges multi-arch speculative build plans into deterministic, idempotent,
/// per-`(repo, commit_sha, arch)` Fleet work-admission tickets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpeculativeWorkAdmissionBridge {
    mode: SpeculativeAdmissionMode,
}

impl SpeculativeWorkAdmissionBridge {
    /// Construct a bridge using `mode`.
    #[must_use]
    pub const fn new(mode: SpeculativeAdmissionMode) -> Self {
        Self { mode }
    }

    /// Active admission mode.
    #[must_use]
    pub const fn mode(self) -> SpeculativeAdmissionMode {
        self.mode
    }

    /// Format the canonical deduplication key `"<repo>:<commit_sha>:<arch>"`.
    #[must_use]
    pub(crate) fn ticket_key(
        repo: &str,
        commit_sha: &str,
        arch: kiln_fleet_core::speculative_build::TargetArch,
    ) -> String {
        format!("{repo}:{commit_sha}:{}", arch.as_str())
    }

    /// Format the canonical deduplication key `"<repo>:<commit_sha>:<arch>:<host>"`
    /// for per-host speculative build tickets.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn host_ticket_key(
        repo: &str,
        commit_sha: &str,
        arch: kiln_fleet_core::speculative_build::TargetArch,
        target_host: &str,
    ) -> String {
        format!("{repo}:{commit_sha}:{}:{target_host}", arch.as_str())
    }

    /// Pure deterministic projection from a [`kiln_fleet_core::speculative_build::SpeculativeBuildPlan`]
    /// into one candidate [`SpeculativeWorkTicket`] per scheduled architecture,
    /// carrying deterministic Nix flake attributes (`target_attrs`) for EVERY
    /// target host in each arch group (never silently dropping non-primary hosts).
    ///
    /// Architectures with zero scheduled jobs (for example when all builders
    /// for that architecture are paused, fenced, or offline) emit no ticket.
    #[must_use]
    pub fn plan_tickets(
        &self,
        plan: &kiln_fleet_core::speculative_build::SpeculativeBuildPlan,
    ) -> Vec<SpeculativeWorkTicket> {
        let mut by_arch: std::collections::BTreeMap<
            kiln_fleet_core::speculative_build::TargetArch,
            Vec<&kiln_fleet_core::speculative_build::SpeculativeBuildJob>,
        > = std::collections::BTreeMap::new();
        for job in &plan.jobs {
            by_arch.entry(job.target_arch).or_default().push(job);
        }

        let Ok(validated_commit_sha) = kiln_types::BoundedText::new(
            plan.commit_sha.as_str(),
            kiln_types::DEFAULT_MAX_ID_BYTES,
            "commit_sha",
        ) else {
            return Vec::new();
        };
        if !validated_commit_sha.is_valid(kiln_types::DEFAULT_MAX_ID_BYTES) {
            return Vec::new();
        }
        let is_dry_run = self.mode == SpeculativeAdmissionMode::DryRunPlanOnly;
        let mut tickets = Vec::with_capacity(by_arch.len());
        for (arch, mut jobs) in by_arch {
            jobs.sort_by(|a, b| {
                std::cmp::Reverse(a.priority)
                    .cmp(&std::cmp::Reverse(b.priority))
                    .then_with(|| a.target_host.cmp(&b.target_host))
                    .then_with(|| a.assigned_builder.cmp(&b.assigned_builder))
            });
            let Some(first) = jobs.first().copied() else {
                continue;
            };
            let assigned_builder = first.assigned_builder.clone();
            let target_hosts: Vec<String> = jobs
                .iter()
                .map(|job| job.target_host.clone())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            let primary_host = if target_hosts.iter().any(|host| host == &assigned_builder) {
                assigned_builder.as_str()
            } else {
                first.target_host.as_str()
            };
            let target_attr =
                format!(".#nixosConfigurations.{primary_host}.config.system.build.toplevel");
            let target_attrs: Vec<String> = target_hosts
                .iter()
                .map(|host| format!(".#nixosConfigurations.{host}.config.system.build.toplevel"))
                .collect();
            let iroh_peers: Vec<String> = jobs
                .iter()
                .map(|job| job.builder_iroh_endpoint_id.trim())
                .filter(|peer| !peer.is_empty())
                .map(str::to_owned)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            tickets.push(SpeculativeWorkTicket {
                ticket_key: Self::ticket_key(&plan.repo, validated_commit_sha.as_str(), arch),
                repo: plan.repo.clone(),
                commit_sha: validated_commit_sha.clone(),
                arch,
                assigned_builder,
                target_attr,
                target_attrs,
                iroh_peers,
                target_hosts,
                dry_run: is_dry_run,
                admitted: false,
                dedup_skipped: false,
                work_id: None,
                admission_error: None,
            });
        }
        tickets
    }

    /// Pure deterministic projection emitting one [`SpeculativeWorkTicket`] for
    /// EVERY target host scheduled in `plan`, grouped deterministically by
    /// `(arch, priority desc, target_host)`.
    #[cfg(test)]
    #[must_use]
    pub fn plan_per_host_tickets(
        &self,
        plan: &kiln_fleet_core::speculative_build::SpeculativeBuildPlan,
    ) -> Vec<SpeculativeWorkTicket> {
        let mut by_arch: std::collections::BTreeMap<
            kiln_fleet_core::speculative_build::TargetArch,
            Vec<&kiln_fleet_core::speculative_build::SpeculativeBuildJob>,
        > = std::collections::BTreeMap::new();
        for job in &plan.jobs {
            by_arch.entry(job.target_arch).or_default().push(job);
        }

        let Ok(validated_commit_sha) = kiln_types::BoundedText::new(
            plan.commit_sha.as_str(),
            kiln_types::DEFAULT_MAX_ID_BYTES,
            "commit_sha",
        ) else {
            return Vec::new();
        };
        if !validated_commit_sha.is_valid(kiln_types::DEFAULT_MAX_ID_BYTES) {
            return Vec::new();
        }
        let is_dry_run = self.mode == SpeculativeAdmissionMode::DryRunPlanOnly;
        let mut tickets = Vec::with_capacity(plan.jobs.len());
        for (arch, mut jobs) in by_arch {
            jobs.sort_by(|a, b| {
                std::cmp::Reverse(a.priority)
                    .cmp(&std::cmp::Reverse(b.priority))
                    .then_with(|| a.target_host.cmp(&b.target_host))
                    .then_with(|| a.assigned_builder.cmp(&b.assigned_builder))
            });
            let mut seen_hosts = std::collections::BTreeSet::new();
            for job in jobs {
                if !seen_hosts.insert(job.target_host.as_str()) {
                    continue;
                }
                let attr = format!(
                    ".#nixosConfigurations.{}.config.system.build.toplevel",
                    job.target_host
                );
                let peer = job.builder_iroh_endpoint_id.trim();
                let iroh_peers = if peer.is_empty() {
                    Vec::new()
                } else {
                    vec![peer.to_owned()]
                };
                tickets.push(SpeculativeWorkTicket {
                    ticket_key: Self::host_ticket_key(
                        &plan.repo,
                        validated_commit_sha.as_str(),
                        arch,
                        &job.target_host,
                    ),
                    repo: plan.repo.clone(),
                    commit_sha: validated_commit_sha.clone(),
                    arch,
                    assigned_builder: job.assigned_builder.clone(),
                    target_attr: attr.clone(),
                    target_attrs: vec![attr],
                    iroh_peers,
                    target_hosts: vec![job.target_host.clone()],
                    dry_run: is_dry_run,
                    admitted: false,
                    dedup_skipped: false,
                    work_id: None,
                    admission_error: None,
                });
            }
        }
        tickets
    }

    /// Process a freshly computed multi-arch speculative plan against `state`'s
    /// bounded deduplication ring and (when opted into
    /// [`SpeculativeAdmissionMode::AdmitToFleetWork`]) `service`'s internal
    /// work-admission path.
    pub fn process_plan(
        &self,
        service: &crate::api::Service,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        state: &mut AutonomousRolloutState,
        plan: &kiln_fleet_core::speculative_build::SpeculativeBuildPlan,
        now_ms: u64,
    ) -> Vec<SpeculativeWorkTicket> {
        let candidates = self.plan_tickets(plan);
        state.work_tickets_planned_total = state
            .work_tickets_planned_total
            .saturating_add(u64::try_from(candidates.len()).unwrap_or(u64::MAX));
        let mut results = Vec::with_capacity(candidates.len());
        let mut dry_run_planned_arches: Vec<&'static str> = Vec::new();
        let mut admitted_arches: Vec<&'static str> = Vec::new();
        for mut ticket in candidates {
            if state.has_dedup_ticket_key(&ticket.ticket_key) {
                ticket.admitted = false;
                ticket.dedup_skipped = true;
                state.work_tickets_dedup_skipped_total =
                    state.work_tickets_dedup_skipped_total.saturating_add(1);
                results.push(ticket);
                continue;
            }

            match self.mode {
                SpeculativeAdmissionMode::DryRunPlanOnly => {
                    ticket.dry_run = true;
                    ticket.admitted = false;
                    ticket.dedup_skipped = false;
                    dry_run_planned_arches.push(ticket.arch.as_str());
                    state.insert_dedup_ticket_key(ticket.ticket_key.clone());
                    state.record_work_ticket(ticket.clone());
                    results.push(ticket);
                }
                SpeculativeAdmissionMode::AdmitToFleetWork => {
                    ticket.dry_run = false;
                    match submit_speculative_ticket_to_service(service, principal, &ticket, now_ms)
                    {
                        Ok(ServiceWorkAdmission::Admitted { work_id }) => {
                            ticket.admitted = true;
                            ticket.dedup_skipped = false;
                            ticket.work_id = work_id;
                            admitted_arches.push(ticket.arch.as_str());
                            state.work_tickets_admitted_total =
                                state.work_tickets_admitted_total.saturating_add(1);
                            state.insert_dedup_ticket_key(ticket.ticket_key.clone());
                            state.record_work_ticket(ticket.clone());
                        }
                        Ok(ServiceWorkAdmission::Duplicate { work_id }) => {
                            ticket.admitted = false;
                            ticket.dedup_skipped = true;
                            ticket.work_id = work_id;
                            state.work_tickets_dedup_skipped_total =
                                state.work_tickets_dedup_skipped_total.saturating_add(1);
                            state.insert_dedup_ticket_key(ticket.ticket_key.clone());
                        }
                        Err(error) => {
                            ticket.admitted = false;
                            ticket.dedup_skipped = false;
                            ticket.admission_error = Some(error.clone());
                            state.work_tickets_admission_errors_total =
                                state.work_tickets_admission_errors_total.saturating_add(1);
                            state.record_work_ticket(ticket.clone());
                            crate::log::warn(
                                "dispatch.speculative_work_admission_failed",
                                serde_json::json!({
                                    "observed_ms": now_ms,
                                    "ticket_key": ticket.ticket_key,
                                    "arch": ticket.arch,
                                    "assigned_builder": ticket.assigned_builder,
                                    "error": error,
                                }),
                            );
                        }
                    }
                    results.push(ticket);
                }
            }
        }
        if !dry_run_planned_arches.is_empty() {
            let detail = format!(
                "Planned {} dry-run speculative ticket(s) for {} ({})",
                dry_run_planned_arches.len(),
                plan.repo,
                dry_run_planned_arches.join(", ")
            );
            state.record_transition(
                now_ms,
                RolloutTransitionKind::SpeculativeTicketsPlanned,
                None,
                Some(&plan.commit_sha),
                &detail,
            );
        }
        if !admitted_arches.is_empty() {
            let detail = format!(
                "Admitted {} speculative build work item(s) for {} ({})",
                admitted_arches.len(),
                plan.repo,
                admitted_arches.join(", ")
            );
            state.record_transition(
                now_ms,
                RolloutTransitionKind::SpeculativeWorkAdmitted,
                None,
                Some(&plan.commit_sha),
                &detail,
            );
        }
        results
    }

    /// Record deterministic dedup-skipped tickets when an immediate repeat tick
    /// short-circuits on [`AutonomousRolloutState::last_speculative_rev`].
    pub(crate) fn record_duplicate_rev_tickets(
        &self,
        state: &mut AutonomousRolloutState,
        repo: &str,
        commit_sha: &str,
        target_arches: &[kiln_fleet_core::speculative_build::TargetArch],
    ) -> Vec<SpeculativeWorkTicket> {
        let is_dry_run = self.mode == SpeculativeAdmissionMode::DryRunPlanOnly;
        let matching: Vec<SpeculativeWorkTicket> = state
            .recent_work_tickets
            .iter()
            .filter(|ticket| {
                ticket.repo == repo
                    && ticket.commit_sha.as_str() == commit_sha
                    && ticket.admission_error.is_none()
                    && state.has_dedup_ticket_key(&ticket.ticket_key)
                    && (target_arches.is_empty() || target_arches.contains(&ticket.arch))
            })
            .cloned()
            .collect();

        let mut skipped = Vec::with_capacity(matching.len());
        let mut seen_keys = std::collections::BTreeSet::new();
        for mut ticket in matching {
            if !seen_keys.insert(ticket.ticket_key.clone()) {
                continue;
            }
            ticket.dry_run = is_dry_run;
            ticket.admitted = false;
            ticket.dedup_skipped = true;
            ticket.admission_error = None;
            state.work_tickets_dedup_skipped_total =
                state.work_tickets_dedup_skipped_total.saturating_add(1);
            skipped.push(ticket);
        }
        skipped
    }
}

enum ServiceWorkAdmission {
    Admitted { work_id: Option<String> },
    Duplicate { work_id: Option<String> },
}

fn submit_speculative_ticket_to_service(
    service: &crate::api::Service,
    principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    ticket: &SpeculativeWorkTicket,
    now_ms: u64,
) -> Result<ServiceWorkAdmission, String> {
    let raw_title = format!("Speculative build {}", ticket.ticket_key);
    let title = kiln_types::truncate_utf8(&raw_title, kiln_impl_core::MAX_TITLE_BYTES);
    let peers = if ticket.iroh_peers.is_empty() {
        "none".to_owned()
    } else {
        ticket.iroh_peers.join(",")
    };
    let attrs_display = ticket.effective_target_attrs().join(", ");
    let raw_outcome = format!(
        "Speculatively build {} at commit {} for {} on builder {} (iroh_peers: {}) [ticket: {}].",
        attrs_display,
        ticket.commit_sha.as_str(),
        ticket.arch.as_str(),
        ticket.assigned_builder,
        peers,
        ticket.ticket_key
    );
    let requested_outcome =
        kiln_types::truncate_utf8(&raw_outcome, kiln_impl_core::MAX_OUTCOME_BYTES);

    let payload = serde_json::json!({
        "repository": ticket.repo,
        "title": title,
        "requested_outcome": requested_outcome,
        "priority": DEFAULT_SPECULATIVE_WORK_PRIORITY,
        "permitted_paths": Vec::<String>::new(),
        "interactive": false,
        "budget_attempts": DEFAULT_SPECULATIVE_WORK_BUDGET_ATTEMPTS,
    });
    let body = serde_json::to_vec(&payload)
        .map_err(|error| format!("failed to serialize /v1/work/admit payload: {error}"))?;
    let request =
        crate::http::Request::new("POST".to_owned(), "/v1/work/admit".to_owned(), None, body);
    let response = service.route_with_principal(principal, &request, now_ms);
    if !(200..300).contains(&response.status) {
        return Err(format!(
            "/v1/work/admit rejected with HTTP {}: {}",
            response.status, response.body
        ));
    }
    let work_id = response
        .body
        .get("work_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    match response
        .body
        .get("outcome")
        .and_then(serde_json::Value::as_str)
    {
        Some("admitted") => Ok(ServiceWorkAdmission::Admitted { work_id }),
        Some("duplicate" | "superseded" | "stale") => {
            Ok(ServiceWorkAdmission::Duplicate { work_id })
        }
        other => Err(format!(
            "/v1/work/admit returned unexpected outcome {other:?}: {}",
            response.body
        )),
    }
}

/// Input supplied to one autonomous speculative-build & watchdog-probe tick.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RolloutTickInput {
    /// Repository identifier (defaults to `onixcomputer/onix-core`).
    pub repo: Option<String>,
    /// Optional `jj` change identifier (defaults to `target_rev`).
    pub change_id: Option<String>,
    /// Target commit revision to plan speculatively (deduped against
    /// [`AutonomousRolloutState::last_speculative_rev`]).
    pub target_rev: Option<String>,
    /// Optional explicit affected hosts. When empty, derived deterministically
    /// from the live hydrated fleet builders filtered by `target_arches`.
    pub affected_hosts: Vec<kiln_fleet_core::speculative_build::AffectedHost>,
    /// Optional target architecture filter (defaults to both `x86_64-linux` and
    /// `aarch64-linux`).
    pub target_arches: Vec<kiln_fleet_core::speculative_build::TargetArch>,
    /// Already-cached `(commit_sha, target_host)` closures in Iroh CAS.
    pub cached_closures: Vec<kiln_fleet_core::speculative_build::CachedClosure>,
    /// Optional CAS publish target override.
    pub default_cas_publish_target: Option<String>,
    /// Optional incoming `onix-watchdog` health probes to evaluate fail-closed.
    pub watchdog_probes: Vec<kiln_fleet_core::canary_rollout::WatchdogHealthProbe>,
    /// Optional watchdog health-gate policy bounds.
    pub watchdog_policy: Option<kiln_fleet_core::canary_rollout::WatchdogGatePolicy>,
    /// Optional canary rollout plan to gate against live fleet readiness.
    pub canary_plan: Option<kiln_fleet_core::canary_rollout::RolloutPlan>,
    /// Optional rollout events applied to `canary_plan` under live fleet gating.
    pub canary_events: Vec<kiln_fleet_core::canary_rollout::RolloutEvent>,
}

/// Recorded execution outcome for one watchdog rollout action processed by
/// [`run_autonomous_rollout_step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutedWatchdogAction {
    pub observed_ms: u64,
    pub host: String,
    pub action: kiln_fleet_core::canary_rollout::WatchdogRolloutAction,
    pub host_paused: bool,
    pub host_resumed: bool,
    pub canary_commands: Vec<kiln_fleet_core::canary_rollout::RolloutCommand>,
}

/// Active canary rollout state machine driven by autonomous watchdog probes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveCanaryRollout {
    pub machine: kiln_fleet_core::canary_rollout::CanaryRolloutMachine,
    pub fence_epoch: u64,
    pub emitted_commands: Vec<kiln_fleet_core::canary_rollout::RolloutCommand>,
}

/// Bounded revision-dedup and evaluation telemetry owned by [`super::Dispatcher`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutonomousRolloutState {
    /// Config gate: disabled by default so default `Dispatcher::tick` loops have
    /// zero unexpected side effects.
    pub enabled: bool,
    /// Work admission policy for [`SpeculativeWorkAdmissionBridge`]
    /// (`DryRunPlanOnly` default; zero external work-queue mutations).
    pub admission_mode: SpeculativeAdmissionMode,
    /// Optional local VCS checkout watched read-only on each enabled
    /// [`super::Dispatcher::tick`] for commit head advances.
    pub watched_checkout: Option<std::path::PathBuf>,
    /// Last commit revision already planned speculatively (idempotent per-rev dedup).
    pub last_speculative_rev: Option<String>,
    /// Total enabled autonomous rollout ticks or reconciliation steps executed.
    pub ticks_total: u64,
    /// Timestamp (ms) of the most recent autonomous rollout tick, if any.
    pub last_tick_ms: Option<u64>,
    /// Most recent bounded VCS head revision observed by the rollout loop.
    pub last_observed_head: Option<String>,
    /// Total speculative build plans produced across ticks.
    pub speculative_plans_total: u64,
    /// Total duplicate-revision ticks skipped as clean no-ops.
    pub speculative_dedup_skips_total: u64,
    /// Total speculative work tickets planned across speculative build plans.
    pub work_tickets_planned_total: u64,
    /// Total speculative work tickets durably admitted into `Service`'s Fleet work queue.
    pub work_tickets_admitted_total: u64,
    /// Total speculative work tickets skipped due to per-`(repo, commit_sha, arch)` deduplication.
    pub work_tickets_dedup_skipped_total: u64,
    /// Total fail-closed speculative work admission errors recorded without panicking.
    pub work_tickets_admission_errors_total: u64,
    /// Total fail-closed VCS head observation errors encountered without dispatching.
    pub vcs_watch_errors_total: u64,
    /// Total live-ingested `onix-watchdog` probes drained from `Service`'s inbox.
    pub watchdog_probes_drained_total: u64,
    /// Total `onix-watchdog` probes evaluated across ticks.
    pub watchdog_probes_evaluated_total: u64,
    /// Total `AdvanceNextWave` actions emitted by watchdog evaluation.
    pub watchdog_advances_total: u64,
    /// Total `HoldAndRetry` actions emitted by watchdog evaluation.
    pub watchdog_holds_total: u64,
    /// Total `AutoRollback` actions emitted by watchdog evaluation.
    pub watchdog_rollbacks_total: u64,
    /// Total `AutoRollback` actions actually executed by `run_autonomous_rollout_step`.
    pub watchdog_auto_rollbacks_executed_total: u64,
    /// Total `AdvanceNextWave` actions actually executed by `run_autonomous_rollout_step`.
    pub watchdog_wave_advances_executed_total: u64,
    /// Most recent `WatchdogHealthOutcome` (`"healthy" | "degraded" | "failed"`), if any.
    pub last_watchdog_outcome: Option<String>,
    /// Bounded FIFO history of recent watchdog evaluations.
    pub recent_watchdog_evaluations:
        std::collections::VecDeque<kiln_fleet_core::canary_rollout::WatchdogGateEvaluation>,
    /// Bounded FIFO history of watchdog actions executed by `run_autonomous_rollout_step`.
    pub recent_executed_watchdog_actions: std::collections::VecDeque<ExecutedWatchdogAction>,
    /// Hosts paused by the autonomous rollout loop due to `AutoRollback`.
    pub watchdog_paused_hosts: std::collections::BTreeSet<String>,
    /// Optional active canary rollout state machine stepped by drained watchdog actions.
    pub active_canary_rollout: Option<ActiveCanaryRollout>,
    /// Optional queued tick input consumed on the next enabled `Dispatcher::tick`.
    pub pending_input: Option<RolloutTickInput>,
    /// Last live-policy generation synced into `enabled`, `admission_mode`, and `watched_checkout`.
    pub synced_live_policy_generation: u64,
    /// Bounded FIFO order of deduplicated `"<repo>:<commit_sha>:<arch>"` keys
    /// (capped at [`MAX_ADMITTED_SPECULATIVE_TICKETS`]).
    admitted_ticket_dedup_order: std::collections::VecDeque<String>,
    /// Membership index mirroring `admitted_ticket_dedup_order` for deterministic O(log N) lookup.
    admitted_ticket_dedup_set: std::collections::BTreeSet<String>,
    /// Bounded FIFO history of recent [`SpeculativeWorkTicket`] entries
    /// (capped at [`MAX_ADMITTED_SPECULATIVE_TICKETS`]).
    recent_work_tickets: std::collections::VecDeque<SpeculativeWorkTicket>,
    /// Total autonomous rollout state transitions recorded across the lifetime
    /// of this rollout loop (monotonically increasing; never resets on eviction).
    pub transitions_total: u64,
    /// Bounded chronological FIFO audit ring of recent rollout transitions
    /// (capped at [`ROLLOUT_TRANSITION_RING_CAPACITY`]).
    recent_transitions: std::collections::VecDeque<RolloutTransitionEvent>,
}

impl AutonomousRolloutState {
    #[must_use]
    pub(super) fn from_live_policy(policy: &kiln_fleet_core::live_policy::LivePolicyState) -> Self {
        Self {
            enabled: policy.autonomous_rollout_enabled,
            admission_mode: policy.speculative_admission_mode,
            watched_checkout: policy
                .autonomous_rollout_checkout
                .as_deref()
                .map(std::path::PathBuf::from),
            synced_live_policy_generation: policy.generation,
            ..Self::default()
        }
    }

    pub(super) fn sync_from_live_policy(
        &mut self,
        policy: &kiln_fleet_core::live_policy::LivePolicyState,
        now_ms: u64,
    ) -> bool {
        if policy.generation != self.synced_live_policy_generation {
            let prev_enabled = self.enabled;
            let prev_mode = self.admission_mode;
            self.enabled = policy.autonomous_rollout_enabled;
            self.admission_mode = policy.speculative_admission_mode;
            self.watched_checkout = policy
                .autonomous_rollout_checkout
                .as_deref()
                .map(std::path::PathBuf::from);
            self.synced_live_policy_generation = policy.generation;
            if self.enabled != prev_enabled || self.admission_mode != prev_mode {
                let detail = format!(
                    "Live policy gen {} synced: autonomous_rollout_enabled={}, speculative_admission_mode={}",
                    policy.generation,
                    self.enabled,
                    self.admission_mode.as_str()
                );
                self.record_transition(
                    now_ms,
                    RolloutTransitionKind::PolicyModeSynced,
                    None,
                    None,
                    &detail,
                );
                return true;
            }
        }
        false
    }

    /// Inspect the bounded FIFO history of recent speculative work tickets
    /// (strictly capped at [`MAX_ADMITTED_SPECULATIVE_TICKETS`]).
    #[must_use]
    pub const fn recent_work_tickets(&self) -> &std::collections::VecDeque<SpeculativeWorkTicket> {
        &self.recent_work_tickets
    }

    /// Inspect the bounded chronological FIFO audit ring of recent rollout
    /// transitions (strictly capped at [`ROLLOUT_TRANSITION_RING_CAPACITY`]).
    #[must_use]
    pub const fn recent_transitions(&self) -> &std::collections::VecDeque<RolloutTransitionEvent> {
        &self.recent_transitions
    }

    /// True if `ticket_key` (`"<repo>:<commit_sha>:<arch>"`) is currently present
    /// in the bounded deduplication ring.
    #[must_use]
    pub fn has_dedup_ticket_key(&self, ticket_key: &str) -> bool {
        self.admitted_ticket_dedup_set.contains(ticket_key)
    }

    /// Current occupancy of the bounded per-`(repo, commit_sha, arch)` deduplication ring.
    #[must_use]
    pub fn dedup_ring_len(&self) -> usize {
        self.admitted_ticket_dedup_order.len()
    }

    /// Build a bounded [`RolloutLoopSnapshot`] for lock-free publication into
    /// [`crate::api::Service`].
    #[must_use]
    pub fn snapshot(&self) -> RolloutLoopSnapshot {
        RolloutLoopSnapshot {
            ticks_total: self.ticks_total,
            last_tick_ms: self.last_tick_ms,
            last_observed_head: self.last_observed_head.clone(),
            speculative_tickets_planned_total: self.work_tickets_planned_total,
            speculative_tickets_admitted_total: self.work_tickets_admitted_total,
            speculative_tickets_deduped_total: self.work_tickets_dedup_skipped_total,
            dedup_ring_len: self.dedup_ring_len(),
            dedup_ring_capacity: MAX_ADMITTED_SPECULATIVE_TICKETS,
            watchdog_probes_drained_total: self.watchdog_probes_drained_total,
            watchdog_advances_total: self.watchdog_advances_total,
            watchdog_rollbacks_total: self.watchdog_rollbacks_total,
            last_watchdog_outcome: self.last_watchdog_outcome.clone(),
            transitions_total: self.transitions_total,
            transition_ring_capacity: ROLLOUT_TRANSITION_RING_CAPACITY,
            recent_transitions: self.recent_transitions.iter().cloned().collect(),
            filtered_since_seq: None,
            cursor_gap_detected: None,
        }
    }

    pub(crate) fn record_transition(
        &mut self,
        observed_ms: u64,
        kind: RolloutTransitionKind,
        host: Option<&str>,
        vcs_head: Option<&str>,
        detail: &str,
    ) {
        let seq = self.transitions_total.saturating_add(1);
        self.transitions_total = seq;
        let bounded_host = host
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| {
                kiln_types::truncate_utf8(
                    value,
                    crate::gateway::core::MAX_ROLLOUT_TRANSITION_HOST_BYTES,
                )
            });
        let bounded_head = vcs_head
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| {
                kiln_types::truncate_utf8(
                    value,
                    crate::gateway::core::MAX_ROLLOUT_OBSERVED_HEAD_BYTES,
                )
            });
        let bounded_detail = kiln_types::truncate_utf8(
            detail.trim(),
            crate::gateway::core::MAX_ROLLOUT_TRANSITION_DETAIL_BYTES,
        );
        while self.recent_transitions.len() >= ROLLOUT_TRANSITION_RING_CAPACITY {
            let _ = self.recent_transitions.pop_front();
        }
        self.recent_transitions.push_back(RolloutTransitionEvent {
            seq,
            observed_ms,
            kind,
            host: bounded_host,
            vcs_head: bounded_head,
            detail: bounded_detail,
        });
    }

    fn record_observed_head(&mut self, rev: &str, now_ms: u64) {
        let trimmed = rev.trim();
        if trimmed.is_empty() {
            return;
        }
        let bounded = kiln_types::truncate_utf8_str(
            trimmed,
            crate::gateway::core::MAX_ROLLOUT_OBSERVED_HEAD_BYTES,
        );
        if self.last_observed_head.as_deref() == Some(bounded) {
            return;
        }
        let previous = self.last_observed_head.replace(bounded.to_owned());
        let detail = match previous {
            Some(prev) => format!("VCS head advanced from {prev} to {bounded}"),
            None => format!("Observed initial VCS head {bounded}"),
        };
        self.record_transition(
            now_ms,
            RolloutTransitionKind::VcsHeadObserved,
            None,
            Some(bounded),
            &detail,
        );
    }

    fn insert_dedup_ticket_key(&mut self, ticket_key: String) {
        if self.admitted_ticket_dedup_set.contains(&ticket_key) {
            return;
        }
        while self.admitted_ticket_dedup_order.len() >= MAX_ADMITTED_SPECULATIVE_TICKETS {
            if let Some(evicted) = self.admitted_ticket_dedup_order.pop_front() {
                let _ = self.admitted_ticket_dedup_set.remove(&evicted);
            }
        }
        let _ = self.admitted_ticket_dedup_set.insert(ticket_key.clone());
        self.admitted_ticket_dedup_order.push_back(ticket_key);
    }

    fn record_work_ticket(&mut self, ticket: SpeculativeWorkTicket) {
        while self.recent_work_tickets.len() >= MAX_ADMITTED_SPECULATIVE_TICKETS {
            let _ = self.recent_work_tickets.pop_front();
        }
        self.recent_work_tickets.push_back(ticket);
    }

    fn record_watchdog_evaluation(
        &mut self,
        evaluation: kiln_fleet_core::canary_rollout::WatchdogGateEvaluation,
        now_ms: u64,
    ) {
        self.watchdog_probes_evaluated_total =
            self.watchdog_probes_evaluated_total.saturating_add(1);
        let outcome_label = match evaluation.outcome {
            kiln_fleet_core::canary_rollout::WatchdogHealthOutcome::Healthy => "healthy",
            kiln_fleet_core::canary_rollout::WatchdogHealthOutcome::Degraded => "degraded",
            kiln_fleet_core::canary_rollout::WatchdogHealthOutcome::Failed => "failed",
        };
        self.last_watchdog_outcome = Some(outcome_label.to_owned());
        match evaluation.action {
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AdvanceNextWave => {
                self.watchdog_advances_total = self.watchdog_advances_total.saturating_add(1);
                let detail = if evaluation.summary.trim().is_empty() {
                    format!(
                        "Watchdog probe healthy for {}; advancing canary wave",
                        evaluation.host
                    )
                } else {
                    format!(
                        "Watchdog advance ({}): {}",
                        evaluation.host, evaluation.summary
                    )
                };
                self.record_transition(
                    now_ms,
                    RolloutTransitionKind::WatchdogCanaryAdvanced,
                    Some(&evaluation.host),
                    None,
                    &detail,
                );
            }
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::HoldAndRetry { .. } => {
                self.watchdog_holds_total = self.watchdog_holds_total.saturating_add(1);
            }
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback => {
                self.watchdog_rollbacks_total = self.watchdog_rollbacks_total.saturating_add(1);
                let reasons = if evaluation.reasons.is_empty() {
                    evaluation.summary.clone()
                } else {
                    evaluation
                        .reasons
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; ")
                };
                let detail = format!(
                    "Watchdog auto-rollback for {}: {}",
                    evaluation.host, reasons
                );
                self.record_transition(
                    now_ms,
                    RolloutTransitionKind::WatchdogCanaryRolledBack,
                    Some(&evaluation.host),
                    None,
                    &detail,
                );
            }
        }
        while self.recent_watchdog_evaluations.len() >= MAX_RETAINED_ROLLOUT_EVALUATIONS {
            let _ = self.recent_watchdog_evaluations.pop_front();
        }
        self.recent_watchdog_evaluations.push_back(evaluation);
    }
}

/// Deterministic report returned by one autonomous rollout reconciliation step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RolloutTickReport {
    pub observed_ms: u64,
    /// Revision evaluated in this tick, if any.
    pub target_rev: Option<String>,
    /// True when `target_rev` matched `last_speculative_rev` and was skipped as a no-op.
    pub speculative_skipped_duplicate: bool,
    /// Speculative build plan produced on a new revision (`None` if no rev or duplicate).
    pub speculative_plan: Option<kiln_fleet_core::speculative_build::SpeculativeBuildPlan>,
    /// Live hydrated builder summary returned by Wave 30's fleet hydration.
    pub speculative_live_fleet: Option<serde_json::Value>,
    /// Deterministic per-`(repo, commit_sha, arch)` speculative work-admission tickets
    /// emitted or deduplicated during this tick.
    pub speculative_work_tickets: Vec<SpeculativeWorkTicket>,
    /// Watchdog health-gate evaluations for every probe in `input.watchdog_probes`.
    pub watchdog_evaluations: Vec<kiln_fleet_core::canary_rollout::WatchdogGateEvaluation>,
    /// Deterministic `(host, action)` pairs derived from `watchdog_evaluations`.
    pub watchdog_actions: Vec<(
        String,
        kiln_fleet_core::canary_rollout::WatchdogRolloutAction,
    )>,
    /// Optional live-gated canary plan evaluation result (when `canary_plan` is supplied).
    pub canary_evaluation: Option<serde_json::Value>,
}

impl super::Dispatcher {
    /// Enable or disable the bounded autonomous rollout reconciliation step
    /// during [`Self::tick`]. Disabled by default for backwards compatibility.
    pub fn set_autonomous_rollout_enabled(&mut self, is_enabled: bool) {
        self.rollout_state.enabled = is_enabled;
    }

    /// Configure [`SpeculativeWorkAdmissionBridge`]'s admission mode
    /// (`DryRunPlanOnly` default vs explicit opt-in `AdmitToFleetWork`).
    pub fn set_speculative_admission_mode(&mut self, mode: SpeculativeAdmissionMode) {
        self.rollout_state.admission_mode = mode;
    }

    /// Currently configured [`SpeculativeAdmissionMode`].
    #[must_use]
    pub const fn speculative_admission_mode(&self) -> SpeculativeAdmissionMode {
        self.rollout_state.admission_mode
    }

    /// Configure an optional local VCS checkout directory watched read-only on
    /// each enabled [`Self::tick`] for new commit revisions.
    pub fn set_watched_checkout(&mut self, checkout: Option<std::path::PathBuf>) {
        self.rollout_state.watched_checkout = checkout;
    }

    /// Currently configured read-only watched VCS checkout path, if any.
    #[must_use]
    pub fn watched_checkout(&self) -> Option<&std::path::Path> {
        self.rollout_state.watched_checkout.as_deref()
    }

    /// Queue one [`RolloutTickInput`] to be consumed on the next enabled
    /// [`Self::tick`].
    pub fn queue_rollout_tick_input(&mut self, input: RolloutTickInput) {
        self.rollout_state.pending_input = Some(input);
    }

    /// Attach an active canary [`kiln_fleet_core::canary_rollout::RolloutPlan`]
    /// so drained watchdog probes drive real `AutoRollback` and
    /// `AdvanceNextWave` state-machine transitions during [`Self::tick`].
    ///
    /// # Errors
    /// Returns a diagnostic if the rollout plan is invalid or cannot enter its
    /// initial wave.
    pub fn attach_active_canary_rollout(
        &mut self,
        plan: kiln_fleet_core::canary_rollout::RolloutPlan,
        fence_epoch: u64,
    ) -> Result<(), String> {
        let mut machine = kiln_fleet_core::canary_rollout::CanaryRolloutMachine::new(plan)
            .map_err(|err| err.to_string())?;
        let mut emitted = machine
            .handle_event(kiln_fleet_core::canary_rollout::RolloutEvent::Start {
                event_fence: fence_epoch,
            })
            .map_err(|err| err.to_string())?;
        let fence_cmds = machine
            .handle_event(
                kiln_fleet_core::canary_rollout::RolloutEvent::FenceAcquired {
                    event_fence: fence_epoch,
                },
            )
            .map_err(|err| err.to_string())?;
        emitted.extend(fence_cmds);
        // Mark wave 0 hosts deployed so incoming watchdog probes immediately gate wave 0.
        if let Some(wave0) = machine.plan.waves.first().cloned() {
            for target in &wave0.hosts {
                let cmds = machine
                    .handle_event(
                        kiln_fleet_core::canary_rollout::RolloutEvent::HostDeploySucceeded {
                            event_fence: fence_epoch,
                            wave_idx: 0,
                            host: target.host.clone(),
                        },
                    )
                    .map_err(|err| err.to_string())?;
                emitted.extend(cmds);
            }
        }
        self.rollout_state.active_canary_rollout = Some(ActiveCanaryRollout {
            machine,
            fence_epoch,
            emitted_commands: emitted,
        });
        Ok(())
    }

    /// Inspect bounded autonomous rollout state and telemetry.
    #[must_use]
    pub const fn rollout_state(&self) -> &AutonomousRolloutState {
        &self.rollout_state
    }

    /// Most recently planned speculative commit revision, if any.
    #[must_use]
    pub fn last_speculative_rev(&self) -> Option<&str> {
        self.rollout_state.last_speculative_rev.as_deref()
    }

    /// Observe `checkout`'s current VCS head revision read-only (Git symbolic
    /// ref, Git worktree `gitdir:` pointer, detached `HEAD`, colocated `jj`/Git,
    /// or pure `jj` op head) and feed the validated revision into one bounded
    /// autonomous speculative-build reconciliation pass.
    ///
    /// # Errors
    /// Fails closed without advancing [`AutonomousRolloutState::last_speculative_rev`]
    /// if VCS observation fails (traversal ref, oversized file, symlink, invalid
    /// revision) or live speculative planning rejects the request.
    pub fn observe_and_tick_checkout(
        &mut self,
        checkout: &std::path::Path,
        now_ms: u64,
    ) -> Result<RolloutTickReport, String> {
        let rev = match super::vcs_watch::observe_checkout_head_rev(checkout) {
            Ok(rev) => rev,
            Err(error) => {
                self.rollout_state.ticks_total = self.rollout_state.ticks_total.saturating_add(1);
                self.rollout_state.last_tick_ms = Some(now_ms);
                self.rollout_state.vcs_watch_errors_total =
                    self.rollout_state.vcs_watch_errors_total.saturating_add(1);
                self.service
                    .update_rollout_loop_snapshot(self.rollout_state.snapshot());
                return Err(error.to_string());
            }
        };
        self.rollout_state.record_observed_head(&rev, now_ms);
        let input = RolloutTickInput {
            target_rev: Some(rev),
            ..RolloutTickInput::default()
        };
        run_autonomous_rollout_reconcile(&self.service, &mut self.rollout_state, &input, now_ms)
    }

    /// Execute one bounded autonomous speculative-build & watchdog-probe
    /// reconciliation step against the live [`crate::api::Service`] fleet
    /// snapshot.
    ///
    /// # Errors
    /// Returns a diagnostic if live speculative or canary planning fails closed
    /// (without advancing `last_speculative_rev`).
    pub fn autonomous_rollout_reconcile(
        &mut self,
        input: &RolloutTickInput,
        now_ms: u64,
    ) -> Result<RolloutTickReport, String> {
        run_autonomous_rollout_reconcile(&self.service, &mut self.rollout_state, input, now_ms)
    }

    /// Config-gated autonomous rollout step invoked inside [`Self::tick`].
    ///
    /// No-op unless [`AutonomousRolloutState::enabled`] is `true`.
    pub(super) fn autonomous_rollout_step(&mut self, now_ms: u64, is_autonomous_reconcile: bool) {
        run_autonomous_rollout_step(
            &self.service,
            &mut self.rollout_state,
            &mut self.store,
            now_ms,
            is_autonomous_reconcile,
        );
    }
}

pub(super) fn run_autonomous_rollout_step(
    service: &crate::api::Service,
    state: &mut AutonomousRolloutState,
    store: &mut kiln_implementer::Implementer,
    now_ms: u64,
    is_autonomous_reconcile: bool,
) {
    if !state.enabled {
        return;
    }
    let drained_probes = service.drain_ingested_watchdog_probes();
    let base_input = if let Some(queued) = state.pending_input.take() {
        Some(queued)
    } else if let Some(checkout) = state.watched_checkout.clone() {
        match super::vcs_watch::observe_checkout_head_rev(&checkout) {
            Ok(rev) => {
                state.record_observed_head(&rev, now_ms);
                Some(RolloutTickInput {
                    target_rev: Some(rev),
                    ..RolloutTickInput::default()
                })
            }
            Err(error) => {
                state.vcs_watch_errors_total = state.vcs_watch_errors_total.saturating_add(1);
                crate::log::warn(
                    "dispatch.autonomous_rollout_vcs_watch_failed",
                    serde_json::json!({
                        "observed_ms": now_ms,
                        "checkout": checkout.display().to_string(),
                        "error": error.to_string(),
                    }),
                );
                None
            }
        }
    } else if is_autonomous_reconcile {
        detect_latest_target_rev(store).map(|detected_rev| RolloutTickInput {
            target_rev: Some(detected_rev),
            ..RolloutTickInput::default()
        })
    } else {
        None
    };
    if base_input.is_none() && drained_probes.is_empty() {
        state.ticks_total = state.ticks_total.saturating_add(1);
        state.last_tick_ms = Some(now_ms);
        service.update_rollout_loop_snapshot(state.snapshot());
        return;
    }
    let input = base_input.unwrap_or_default();
    match run_autonomous_rollout_reconcile_with_drained(
        service,
        state,
        &input,
        &drained_probes,
        now_ms,
    ) {
        Ok(report) => {
            if !report.watchdog_actions.is_empty() {
                execute_watchdog_rollout_actions(
                    service,
                    state,
                    &report,
                    &drained_probes,
                    &input,
                    now_ms,
                    is_autonomous_reconcile,
                );
                service.update_rollout_loop_snapshot(state.snapshot());
            }
        }
        Err(error) => {
            crate::log::warn(
                "dispatch.autonomous_rollout_failed",
                serde_json::json!({ "observed_ms": now_ms, "error": error }),
            );
        }
    }
}

fn execute_watchdog_rollout_actions(
    service: &crate::api::Service,
    state: &mut AutonomousRolloutState,
    report: &RolloutTickReport,
    drained_probes: &[crate::gateway::core::IngestedWatchdogProbe],
    input: &RolloutTickInput,
    now_ms: u64,
    is_autonomous_reconcile: bool,
) {
    let principal = coordinator_principal(&service.config.machine);
    let enrolled_machines = service.config.machines();
    let mut mutated = false;

    for (idx, (host, action)) in report.watchdog_actions.iter().enumerate() {
        let matched_probe = drained_probes
            .iter()
            .find(|entry| entry.probe.host == *host)
            .map(|entry| (&entry.probe, entry.policy.clone()))
            .or_else(|| {
                input
                    .watchdog_probes
                    .iter()
                    .find(|probe| probe.host == *host)
                    .map(|probe| (probe, input.watchdog_policy.clone()))
            });
        let evaluation_summary = report
            .watchdog_evaluations
            .get(idx)
            .map(|eval| eval.summary.as_str())
            .unwrap_or("");

        match action {
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback => {
                state.watchdog_auto_rollbacks_executed_total = state
                    .watchdog_auto_rollbacks_executed_total
                    .saturating_add(1);
                let canary_commands =
                    step_active_canary_on_watchdog(state, host, *action, matched_probe);
                let mut host_paused = false;
                if is_autonomous_reconcile && enrolled_machines.contains(host.as_str()) {
                    let reason = if evaluation_summary.is_empty() {
                        format!("watchdog auto-rollback for {host}")
                    } else {
                        format!("watchdog auto-rollback for {host}: {evaluation_summary}")
                    };
                    let pause_path = format!("/v1/machines/{host}/pause");
                    let payload = serde_json::json!({ "reason": reason });
                    match route_live_json_post(service, &principal, &pause_path, &payload, now_ms) {
                        Ok(_) => {
                            host_paused = true;
                            state.watchdog_paused_hosts.insert(host.clone());
                        }
                        Err(error) => {
                            crate::log::warn(
                                "dispatch.autonomous_rollout_pause_failed",
                                serde_json::json!({
                                    "observed_ms": now_ms,
                                    "host": host,
                                    "error": error,
                                }),
                            );
                        }
                    }
                }
                crate::log::warn(
                    "dispatch.autonomous_rollout_watchdog_rollback",
                    serde_json::json!({
                        "observed_ms": now_ms,
                        "host": host,
                        "host_paused": host_paused,
                        "canary_command_count": canary_commands.len(),
                        "summary": evaluation_summary,
                    }),
                );
                record_executed_watchdog_action(
                    state,
                    ExecutedWatchdogAction {
                        observed_ms: now_ms,
                        host: host.clone(),
                        action: *action,
                        host_paused,
                        host_resumed: false,
                        canary_commands,
                    },
                );
                mutated = true;
            }
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AdvanceNextWave => {
                state.watchdog_wave_advances_executed_total = state
                    .watchdog_wave_advances_executed_total
                    .saturating_add(1);
                let canary_commands =
                    step_active_canary_on_watchdog(state, host, *action, matched_probe);
                let mut host_resumed = false;
                if is_autonomous_reconcile && state.watchdog_paused_hosts.remove(host) {
                    let resume_path = format!("/v1/machines/{host}/resume");
                    match route_live_json_post(
                        service,
                        &principal,
                        &resume_path,
                        &serde_json::json!({}),
                        now_ms,
                    ) {
                        Ok(_) => {
                            host_resumed = true;
                        }
                        Err(error) => {
                            state.watchdog_paused_hosts.insert(host.clone());
                            crate::log::warn(
                                "dispatch.autonomous_rollout_resume_failed",
                                serde_json::json!({
                                    "observed_ms": now_ms,
                                    "host": host,
                                    "error": error,
                                }),
                            );
                        }
                    }
                }
                crate::log::info(
                    "dispatch.autonomous_rollout_watchdog_advance",
                    serde_json::json!({
                        "observed_ms": now_ms,
                        "host": host,
                        "host_resumed": host_resumed,
                        "canary_command_count": canary_commands.len(),
                        "summary": evaluation_summary,
                    }),
                );
                record_executed_watchdog_action(
                    state,
                    ExecutedWatchdogAction {
                        observed_ms: now_ms,
                        host: host.clone(),
                        action: *action,
                        host_paused: false,
                        host_resumed,
                        canary_commands,
                    },
                );
                mutated = true;
            }
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::HoldAndRetry { .. } => {
                crate::log::info(
                    "dispatch.autonomous_rollout_watchdog_hold",
                    serde_json::json!({
                        "observed_ms": now_ms,
                        "host": host,
                        "action": action,
                    }),
                );
            }
        }
    }
    if mutated {
        service.notify_watch();
    }
}

fn step_active_canary_on_watchdog(
    state: &mut AutonomousRolloutState,
    host: &str,
    action: kiln_fleet_core::canary_rollout::WatchdogRolloutAction,
    matched_probe: Option<(
        &kiln_fleet_core::canary_rollout::WatchdogHealthProbe,
        Option<kiln_fleet_core::canary_rollout::WatchdogGatePolicy>,
    )>,
) -> Vec<kiln_fleet_core::canary_rollout::RolloutCommand> {
    let Some(active) = state.active_canary_rollout.as_mut() else {
        return Vec::new();
    };
    let wave_idx = match active.machine.state {
        kiln_fleet_core::canary_rollout::RolloutState::AwaitingHealthProof { wave_idx }
        | kiln_fleet_core::canary_rollout::RolloutState::DeployingWave { wave_idx } => wave_idx,
        _ => return Vec::new(),
    };
    let host_in_wave = active
        .machine
        .plan
        .waves
        .get(wave_idx)
        .is_some_and(|wave| wave.hosts.iter().any(|target| target.host == host));
    if !host_in_wave {
        return Vec::new();
    }
    let Some((probe, policy)) = matched_probe else {
        return Vec::new();
    };
    let mut emitted = Vec::new();
    match active.machine.handle_event(
        kiln_fleet_core::canary_rollout::RolloutEvent::WatchdogProbeReported {
            event_fence: active.fence_epoch,
            wave_idx,
            probe: probe.clone(),
            policy,
        },
    ) {
        Ok(cmds) => {
            active.emitted_commands.extend(cmds.iter().cloned());
            emitted.extend(cmds);
        }
        Err(error) => {
            crate::log::warn(
                "dispatch.autonomous_rollout_canary_step_failed",
                serde_json::json!({ "host": host, "wave_idx": wave_idx, "error": error.to_string() }),
            );
            return emitted;
        }
    }
    if matches!(
        action,
        kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AdvanceNextWave
    ) && matches!(
        active.machine.state,
        kiln_fleet_core::canary_rollout::RolloutState::Advancing { .. }
    ) {
        match active.machine.handle_event(
            kiln_fleet_core::canary_rollout::RolloutEvent::AdvanceWave {
                event_fence: active.fence_epoch,
            },
        ) {
            Ok(cmds) => {
                active.emitted_commands.extend(cmds.iter().cloned());
                emitted.extend(cmds);
            }
            Err(error) => {
                crate::log::warn(
                    "dispatch.autonomous_rollout_canary_advance_failed",
                    serde_json::json!({ "host": host, "wave_idx": wave_idx, "error": error.to_string() }),
                );
            }
        }
    }
    emitted
}

fn record_executed_watchdog_action(
    state: &mut AutonomousRolloutState,
    executed: ExecutedWatchdogAction,
) {
    while state.recent_executed_watchdog_actions.len() >= MAX_RETAINED_ROLLOUT_EVALUATIONS {
        let _ = state.recent_executed_watchdog_actions.pop_front();
    }
    state.recent_executed_watchdog_actions.push_back(executed);
}

fn detect_latest_target_rev(store: &mut kiln_implementer::Implementer) -> Option<String> {
    let state = store.fleet_state().ok()?;
    state
        .machine_specs
        .values()
        .filter(|spec| !spec.target_rev.trim().is_empty())
        .max_by(|a, b| {
            a.updated_ms
                .cmp(&b.updated_ms)
                .then_with(|| a.machine.cmp(&b.machine))
        })
        .map(|spec| spec.target_rev.clone())
}

fn coordinator_principal(machine: &str) -> kiln_fleet_core::multi_user::PrincipalIdentity {
    kiln_fleet_core::multi_user::PrincipalIdentity {
        machine: machine.to_owned(),
        user_login: None,
        token_id: None,
        role: kiln_fleet_core::tokens::TokenRole::Admin,
        allowed_repos: vec!["*".to_owned()],
    }
}

fn route_live_json_post(
    service: &crate::api::Service,
    principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    path: &str,
    payload: &serde_json::Value,
    now_ms: u64,
) -> Result<serde_json::Value, String> {
    let body = serde_json::to_vec(payload)
        .map_err(|error| format!("failed to serialize {path} payload: {error}"))?;
    let request = crate::http::Request::new("POST".to_owned(), path.to_owned(), None, body);
    let response = service.route_with_principal(principal, &request, now_ms);
    if response.status != 200 {
        return Err(format!(
            "{path} rejected with HTTP {}: {}",
            response.status, response.body
        ));
    }
    Ok(response.body)
}

fn build_live_speculative_payload(rev: &str, input: &RolloutTickInput) -> serde_json::Value {
    let repo = input
        .repo
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_AUTONOMOUS_ROLLOUT_REPO);
    let change_id = input
        .change_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(rev);
    let mut payload = if input.affected_hosts.is_empty() {
        let mut obj = serde_json::json!({
            "commit_rev": rev,
            "repo": repo,
            "change_id": change_id,
            "use_live_fleet": true,
            "cached_closures": input.cached_closures,
        });
        if !input.target_arches.is_empty()
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("arches".to_owned(), serde_json::json!(input.target_arches));
        }
        obj
    } else {
        let mut obj = serde_json::json!({
            "commit": {
                "repo": repo,
                "change_id": change_id,
                "commit_sha": rev,
                "affected_hosts": input.affected_hosts,
            },
            "use_live_fleet": true,
            "cached_closures": input.cached_closures,
        });
        if !input.target_arches.is_empty()
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("arches".to_owned(), serde_json::json!(input.target_arches));
        }
        obj
    };
    if let Some(cas_target) = &input.default_cas_publish_target
        && let Some(map) = payload.as_object_mut()
    {
        map.insert(
            "default_cas_publish_target".to_owned(),
            serde_json::json!(cas_target),
        );
    }
    payload
}

fn decode_speculative_plan_response(
    response: &serde_json::Value,
) -> Result<
    (
        kiln_fleet_core::speculative_build::SpeculativeBuildPlan,
        Option<serde_json::Value>,
    ),
    String,
> {
    let repo = response
        .get("repo")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "live speculative-plan response missing `repo`".to_owned())?
        .to_owned();
    let change_id = response
        .get("change_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "live speculative-plan response missing `change_id`".to_owned())?
        .to_owned();
    let commit_sha = response
        .get("commit_sha")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "live speculative-plan response missing `commit_sha`".to_owned())
        .and_then(|raw| {
            kiln_fleet_core::GitRevision::parse(raw)
                .map_err(|err| format!("invalid live speculative-plan `commit_sha`: {err}"))
        })?;
    let jobs: Vec<kiln_fleet_core::speculative_build::SpeculativeBuildJob> =
        serde_json::from_value(
            response
                .get("jobs")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
        )
        .map_err(|error| format!("invalid speculative-plan jobs payload: {error}"))?;
    let skipped: Vec<kiln_fleet_core::speculative_build::SkippedHostBuild> =
        serde_json::from_value(
            response
                .get("skipped")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
        )
        .map_err(|error| format!("invalid speculative-plan skipped payload: {error}"))?;
    let live_fleet = response.get("live_fleet").cloned();
    Ok((
        kiln_fleet_core::speculative_build::SpeculativeBuildPlan {
            repo,
            change_id,
            commit_sha,
            jobs,
            skipped,
        },
        live_fleet,
    ))
}

fn run_autonomous_rollout_reconcile(
    service: &crate::api::Service,
    state: &mut AutonomousRolloutState,
    input: &RolloutTickInput,
    now_ms: u64,
) -> Result<RolloutTickReport, String> {
    run_autonomous_rollout_reconcile_with_drained(service, state, input, &[], now_ms)
}

fn run_autonomous_rollout_reconcile_with_drained(
    service: &crate::api::Service,
    state: &mut AutonomousRolloutState,
    input: &RolloutTickInput,
    drained_probes: &[crate::gateway::core::IngestedWatchdogProbe],
    now_ms: u64,
) -> Result<RolloutTickReport, String> {
    state.ticks_total = state.ticks_total.saturating_add(1);
    state.last_tick_ms = Some(now_ms);
    if !drained_probes.is_empty() {
        state.watchdog_probes_drained_total = state
            .watchdog_probes_drained_total
            .saturating_add(u64::try_from(drained_probes.len()).unwrap_or(u64::MAX));
    }
    let result =
        run_autonomous_rollout_reconcile_inner(service, state, input, drained_probes, now_ms);
    service.update_rollout_loop_snapshot(state.snapshot());
    result
}

fn run_autonomous_rollout_reconcile_inner(
    service: &crate::api::Service,
    state: &mut AutonomousRolloutState,
    input: &RolloutTickInput,
    drained_probes: &[crate::gateway::core::IngestedWatchdogProbe],
    now_ms: u64,
) -> Result<RolloutTickReport, String> {
    let principal = coordinator_principal(&service.config.machine);
    let mut report = RolloutTickReport {
        observed_ms: now_ms,
        ..RolloutTickReport::default()
    };

    // 1. Idempotent per-revision speculative build planning over live hydrated builders,
    //    bridged into per-(repo, commit_sha, arch) deduplicated Fleet work tickets.
    if let Some(rev) = input
        .target_rev
        .as_deref()
        .map(str::trim)
        .filter(|rev| !rev.is_empty())
    {
        state.record_observed_head(rev, now_ms);
        let bridge = SpeculativeWorkAdmissionBridge::new(state.admission_mode);
        let effective_repo = input
            .repo
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_AUTONOMOUS_ROLLOUT_REPO);
        report.target_rev = Some(rev.to_owned());
        if state.last_speculative_rev.as_deref() == Some(rev) {
            report.speculative_skipped_duplicate = true;
            state.speculative_dedup_skips_total =
                state.speculative_dedup_skips_total.saturating_add(1);
            report.speculative_work_tickets = bridge.record_duplicate_rev_tickets(
                state,
                effective_repo,
                rev,
                &input.target_arches,
            );
        } else {
            let payload = build_live_speculative_payload(rev, input);
            let body = route_live_json_post(
                service,
                &principal,
                "/v1/fleet/speculative-plan",
                &payload,
                now_ms,
            )?;
            let (plan, live_fleet) = decode_speculative_plan_response(&body)?;
            let work_tickets = bridge.process_plan(service, &principal, state, &plan, now_ms);
            let has_admission_error = work_tickets
                .iter()
                .any(|ticket| ticket.admission_error.is_some());
            // Only advance `last_speculative_rev` after all tickets in `process_plan`
            // succeeded without admission errors so transient failures retry on the next tick.
            if !has_admission_error {
                state.last_speculative_rev = Some(rev.to_owned());
            }
            state.speculative_plans_total = state.speculative_plans_total.saturating_add(1);
            crate::log::info(
                "dispatch.autonomous_speculative_plan",
                serde_json::json!({
                    "observed_ms": now_ms,
                    "commit_sha": plan.commit_sha,
                    "job_count": plan.jobs.len(),
                    "skipped_count": plan.skipped.len(),
                    "work_ticket_count": work_tickets.len(),
                    "admission_mode": bridge.mode(),
                }),
            );
            report.speculative_plan = Some(plan);
            report.speculative_live_fleet = live_fleet;
            report.speculative_work_tickets = work_tickets;
        }
    }

    // 2. Fail-closed `onix-watchdog` health-gate evaluation on live-ingested
    //    probes drained from `Service` plus any explicitly queued probes.
    let fallback_policy = input.watchdog_policy.clone().unwrap_or_default();
    for ingested in drained_probes {
        let effective_policy = ingested.policy.as_ref().unwrap_or(&fallback_policy);
        let evaluation = kiln_fleet_core::canary_rollout::evaluate_watchdog_health_gate(
            &ingested.probe,
            effective_policy,
        );
        crate::log::info(
            "dispatch.autonomous_watchdog_probe_evaluated",
            serde_json::json!({
                "observed_ms": now_ms,
                "ingested_at_ms": ingested.ingested_at_ms,
                "host": evaluation.host,
                "outcome": evaluation.outcome,
                "action": evaluation.action,
            }),
        );
        report
            .watchdog_actions
            .push((evaluation.host.clone(), evaluation.action));
        state.record_watchdog_evaluation(evaluation.clone(), now_ms);
        report.watchdog_evaluations.push(evaluation);
    }
    for probe in &input.watchdog_probes {
        let evaluation =
            kiln_fleet_core::canary_rollout::evaluate_watchdog_health_gate(probe, &fallback_policy);
        report
            .watchdog_actions
            .push((evaluation.host.clone(), evaluation.action));
        state.record_watchdog_evaluation(evaluation.clone(), now_ms);
        report.watchdog_evaluations.push(evaluation);
    }

    // 3. Optional live-gated canary promotion evaluation reusing Wave 30 live host hydration.
    if let Some(canary_plan) = &input.canary_plan {
        let mut combined_probes: Vec<kiln_fleet_core::canary_rollout::WatchdogHealthProbe> =
            Vec::with_capacity(
                drained_probes
                    .len()
                    .saturating_add(input.watchdog_probes.len()),
            );
        combined_probes.extend(drained_probes.iter().map(|entry| entry.probe.clone()));
        combined_probes.extend(input.watchdog_probes.iter().cloned());
        let mut payload = serde_json::json!({
            "use_live_fleet": true,
            "plan": canary_plan,
            "events": input.canary_events,
            "watchdog_probes": combined_probes,
        });
        if let Some(policy_override) = &input.watchdog_policy
            && let Some(map) = payload.as_object_mut()
        {
            map.insert(
                "watchdog_policy".to_owned(),
                serde_json::json!(policy_override),
            );
        }
        let body = route_live_json_post(
            service,
            &principal,
            "/v1/fleet/canary-plan",
            &payload,
            now_ms,
        )?;
        report.canary_evaluation = Some(body);
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::{
        AutonomousRolloutState, MAX_ADMITTED_SPECULATIVE_TICKETS, MAX_RETAINED_ROLLOUT_EVALUATIONS,
        ROLLOUT_TRANSITION_RING_CAPACITY, RolloutTickInput, RolloutTransitionKind,
        SpeculativeAdmissionMode, SpeculativeWorkAdmissionBridge, SpeculativeWorkTicket,
    };
    use crate::orchestrate::runner::cycle::Dispatcher;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    struct TestFleet {
        _dir: tempfile::TempDir,
        service: std::sync::Arc<crate::api::Service>,
        dispatcher: Dispatcher,
    }

    fn spawn_multi_arch_dispatcher() -> TestResult<TestFleet> {
        let dir = tempfile::tempdir()?;
        let enrollment = kiln_impl_core::Enrollment {
            repositories: std::collections::BTreeSet::from(["onixcomputer/onix-core".to_owned()]),
            actors: std::collections::BTreeSet::from(["operator".to_owned()]),
        };
        std::fs::write(
            dir.path().join("enrollment.json"),
            serde_json::to_vec(&enrollment)?,
        )?;
        let ep_aspen1 = "1111111111111111111111111111111111111111111111111111111111111111";
        let ep_aspen2 = "2222222222222222222222222222222222222222222222222222222222222222";
        let ep_mac_pro = "3333333333333333333333333333333333333333333333333333333333333333";
        let cfg_json = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:0"],
            "peers": {
                "aspen1.tail.ts.net": "aspen1",
                "aspen2.tail.ts.net": "aspen2",
                "britton-mac-pro.tail.ts.net": "britton-mac-pro"
            },
            "iroh_peers": {
                ep_aspen1: "aspen1",
                ep_aspen2: "aspen2",
                ep_mac_pro: "britton-mac-pro"
            },
            "operators": ["britton-desktop"],
            "tailscale": "/run/current-system/sw/bin/tailscale",
            "implementer": {
                "database": dir.path().join("implementer.sqlite"),
                "enrollment": dir.path().join("enrollment.json"),
            },
            "inventory": dir.path().join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
        });
        let parsed = crate::config::FleetConfig::from_json(&serde_json::to_vec(&cfg_json)?)?;
        let service = std::sync::Arc::new(crate::api::Service::new(parsed)?);
        let mut dispatcher = Dispatcher::new(std::sync::Arc::clone(&service))?;
        dispatcher.set_pressure_sampling_enabled(false);
        Ok(TestFleet {
            _dir: dir,
            service,
            dispatcher,
        })
    }

    fn route_operator_post(
        service: &crate::api::Service,
        path: &str,
        body: &serde_json::Value,
        now_ms: u64,
    ) -> TestResult<serde_json::Value> {
        let principal = super::coordinator_principal(&service.config.machine);
        let req = crate::http::Request::new(
            "POST".to_owned(),
            path.to_owned(),
            None,
            serde_json::to_vec(body)?,
        );
        let resp = service.route_with_principal(&principal, &req, now_ms);
        if !(200..300).contains(&resp.status) {
            return Err(format!("{path} failed ({}): {}", resp.status, resp.body).into());
        }
        Ok(resp.body)
    }

    fn report_healthy_host(
        service: &crate::api::Service,
        machine: &str,
        rev: &str,
        generation: u64,
        now_ms: u64,
    ) -> TestResult {
        let payload = serde_json::json!({
            "observed_rev": rev,
            "observed_generation": generation,
            "system_path": format!("/nix/store/00000000000000000000000000000000-nixos-system-{machine}"),
            "conditions": [
                {
                    "kind": "ready",
                    "status": "true",
                    "observed_generation": generation,
                    "reason": "systemd ready",
                    "updated_ms": now_ms
                },
                {
                    "kind": "smoke_passed",
                    "status": "true",
                    "observed_generation": generation,
                    "reason": "onix-watchdog green",
                    "updated_ms": now_ms
                }
            ]
        });
        let _ = route_operator_post(
            service,
            &format!("/v1/machines/{machine}/status"),
            &payload,
            now_ms,
        )?;
        Ok(())
    }

    fn three_wave_plan(fence_epoch: u64) -> kiln_fleet_core::canary_rollout::RolloutPlan {
        let gates = kiln_fleet_core::canary_rollout::HealthGate::standard_fleet_gates();
        kiln_fleet_core::canary_rollout::RolloutPlan {
            rollout_id: "rollout-wave31-loop".to_owned(),
            commit_sha: kiln_fleet_core::GitRevision::parse("rev-wave31-001")
                .unwrap_or_else(|err| unreachable!("{err}")),
            fence_epoch,
            waves: vec![
                kiln_fleet_core::canary_rollout::RolloutWave {
                    name: "wave0-canary-aspen2".to_owned(),
                    hosts: vec![kiln_fleet_core::canary_rollout::RolloutHostTarget {
                        host: "aspen2".to_owned(),
                        previous_generation: "/nix/var/nix/profiles/system-41-link".to_owned(),
                    }],
                    required_health_gates: gates.clone(),
                    watchdog_timeout_ms: 60_000,
                },
                kiln_fleet_core::canary_rollout::RolloutWave {
                    name: "wave1-aspen1".to_owned(),
                    hosts: vec![kiln_fleet_core::canary_rollout::RolloutHostTarget {
                        host: "aspen1".to_owned(),
                        previous_generation: "/nix/var/nix/profiles/system-52-link".to_owned(),
                    }],
                    required_health_gates: gates.clone(),
                    watchdog_timeout_ms: 60_000,
                },
                kiln_fleet_core::canary_rollout::RolloutWave {
                    name: "wave2-britton-mac-pro".to_owned(),
                    hosts: vec![kiln_fleet_core::canary_rollout::RolloutHostTarget {
                        host: "britton-mac-pro".to_owned(),
                        previous_generation: "/nix/var/nix/profiles/system-18-link".to_owned(),
                    }],
                    required_health_gates: gates,
                    watchdog_timeout_ms: 90_000,
                },
            ],
        }
    }

    #[test]
    fn new_rev_triggers_single_multi_arch_speculative_plan_and_dedups_second_tick() -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
        report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        let tick1_input = RolloutTickInput {
            target_rev: Some("rev-wave31-aaa".to_owned()),
            ..RolloutTickInput::default()
        };
        let report1 = fleet
            .dispatcher
            .autonomous_rollout_reconcile(&tick1_input, now_ms)?;
        assert!(!report1.speculative_skipped_duplicate);
        assert_eq!(report1.target_rev.as_deref(), Some("rev-wave31-aaa"));
        let plan1 = report1
            .speculative_plan
            .as_ref()
            .ok_or("expected speculative plan on first rev")?;
        assert_eq!(plan1.commit_sha, "rev-wave31-aaa");
        assert!(plan1.skipped.is_empty());
        assert_eq!(plan1.jobs.len(), 4);
        assert!(
            plan1.jobs.iter().any(|job| job.target_arch
                == kiln_fleet_core::speculative_build::TargetArch::X86_64Linux),
            "expected x86_64-linux speculative build job"
        );
        assert!(
            plan1.jobs.iter().any(|job| job.target_arch
                == kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux
                && job.assigned_builder == "britton-mac-pro"),
            "expected aarch64-linux speculative build job on britton-mac-pro"
        );
        assert_eq!(
            fleet.dispatcher.last_speculative_rev(),
            Some("rev-wave31-aaa")
        );
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .speculative_dedup_skips_total,
            0
        );

        // Second tick on the SAME revision must be a clean no-op!
        let report2 = fleet
            .dispatcher
            .autonomous_rollout_reconcile(&tick1_input, now_ms + 5_000)?;
        assert!(report2.speculative_skipped_duplicate);
        assert!(report2.speculative_plan.is_none());
        assert!(report2.speculative_live_fleet.is_none());
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .speculative_dedup_skips_total,
            1
        );

        // Advancing to a NEW revision triggers a fresh speculative plan.
        let tick3_input = RolloutTickInput {
            target_rev: Some("rev-wave31-bbb".to_owned()),
            ..RolloutTickInput::default()
        };
        let report3 = fleet
            .dispatcher
            .autonomous_rollout_reconcile(&tick3_input, now_ms + 10_000)?;
        assert!(!report3.speculative_skipped_duplicate);
        assert_eq!(
            report3
                .speculative_plan
                .as_ref()
                .map(|p| p.commit_sha.as_str()),
            Some("rev-wave31-bbb")
        );
        assert_eq!(
            fleet.dispatcher.last_speculative_rev(),
            Some("rev-wave31-bbb")
        );
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);
        Ok(())
    }

    #[test]
    fn watchdog_probes_emit_advance_hold_and_fail_closed_auto_rollback() -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;

        let policy = kiln_fleet_core::canary_rollout::WatchdogGatePolicy {
            max_probe_age_secs: 60,
            expected_generation_digest: Some("sha256:gen42".to_owned()),
            max_degraded_retries: 2,
        };
        let healthy = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
            host: "aspen2".to_owned(),
            systemd_units_active: true,
            failed_units: Vec::new(),
            creds_agent_healthy: true,
            vault_unsealed: true,
            tailscale_reachable: true,
            generation_digest: Some("sha256:gen42".to_owned()),
            expected_generation_digest: None,
            probe_age_secs: 5,
            max_probe_age_secs: None,
            retry_attempt: 0,
        };
        let degraded = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
            host: "aspen1".to_owned(),
            systemd_units_active: false,
            failed_units: vec!["onix-creds-agent.service".to_owned()],
            creds_agent_healthy: false,
            vault_unsealed: true,
            tailscale_reachable: true,
            generation_digest: Some("sha256:gen42".to_owned()),
            expected_generation_digest: None,
            probe_age_secs: 8,
            max_probe_age_secs: None,
            retry_attempt: 0,
        };
        let stale = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
            host: "aspen2-stale".to_owned(),
            probe_age_secs: 95,
            ..healthy.clone()
        };
        let vault_sealed = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
            host: "aspen2-sealed".to_owned(),
            vault_unsealed: false,
            ..healthy.clone()
        };
        let digest_mismatch = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
            host: "aspen2-mismatch".to_owned(),
            generation_digest: Some("sha256:wrong-gen41".to_owned()),
            ..healthy.clone()
        };

        let input = RolloutTickInput {
            watchdog_probes: vec![healthy, degraded, stale, vault_sealed, digest_mismatch],
            watchdog_policy: Some(policy),
            ..RolloutTickInput::default()
        };
        let report = fleet
            .dispatcher
            .autonomous_rollout_reconcile(&input, now_ms)?;
        assert_eq!(report.watchdog_evaluations.len(), 5);
        assert_eq!(
            report.watchdog_actions,
            vec![
                (
                    "aspen2".to_owned(),
                    kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AdvanceNextWave,
                ),
                (
                    "aspen1".to_owned(),
                    kiln_fleet_core::canary_rollout::WatchdogRolloutAction::HoldAndRetry {
                        next_attempt: 1,
                        remaining_retries: 1,
                    },
                ),
                (
                    "aspen2-stale".to_owned(),
                    kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback,
                ),
                (
                    "aspen2-sealed".to_owned(),
                    kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback,
                ),
                (
                    "aspen2-mismatch".to_owned(),
                    kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback,
                ),
            ]
        );
        let state = fleet.dispatcher.rollout_state();
        assert_eq!(state.watchdog_probes_evaluated_total, 5);
        assert_eq!(state.watchdog_advances_total, 1);
        assert_eq!(state.watchdog_holds_total, 1);
        assert_eq!(state.watchdog_rollbacks_total, 3);
        assert_eq!(state.recent_watchdog_evaluations.len(), 5);

        // Verify recent_watchdog_evaluations stays strictly bounded at MAX_RETAINED_ROLLOUT_EVALUATIONS.
        for idx in 0..(MAX_RETAINED_ROLLOUT_EVALUATIONS + 10) {
            let probe = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
                host: format!("host-{idx}"),
                systemd_units_active: true,
                failed_units: Vec::new(),
                creds_agent_healthy: true,
                vault_unsealed: true,
                tailscale_reachable: true,
                generation_digest: None,
                expected_generation_digest: None,
                probe_age_secs: 1,
                max_probe_age_secs: None,
                retry_attempt: 0,
            };
            let _ = fleet.dispatcher.autonomous_rollout_reconcile(
                &RolloutTickInput {
                    watchdog_probes: vec![probe],
                    ..RolloutTickInput::default()
                },
                now_ms + idx as u64,
            )?;
        }
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .recent_watchdog_evaluations
                .len(),
            MAX_RETAINED_ROLLOUT_EVALUATIONS
        );
        Ok(())
    }

    #[test]
    fn paused_and_fenced_hosts_excluded_from_speculative_dispatch_and_halt_canary_promotion()
    -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
        report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        // Pause aspen1 and acquire an active Kiln claim fence on britton-desktop system!
        let _ = route_operator_post(
            &fleet.service,
            "/v1/machines/aspen1/pause",
            &serde_json::json!({ "reason": "maintenance window" }),
            now_ms,
        )?;
        let _ = route_operator_post(
            &fleet.service,
            "/v1/claims",
            &serde_json::json!({
                "scope": "britton-desktop system",
                "purpose": "manual deploy hold",
                "tool": "onix-deploy",
                "session": "deploy-fence-wave31",
                "lease_minutes": 15
            }),
            now_ms,
        )?;

        let healthy_aspen2_probe = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
            host: "aspen2".to_owned(),
            systemd_units_active: true,
            failed_units: Vec::new(),
            creds_agent_healthy: true,
            vault_unsealed: true,
            tailscale_reachable: true,
            generation_digest: Some("sha256:gen42".to_owned()),
            expected_generation_digest: None,
            probe_age_secs: 3,
            max_probe_age_secs: None,
            retry_attempt: 0,
        };
        let policy = kiln_fleet_core::canary_rollout::WatchdogGatePolicy {
            max_probe_age_secs: 60,
            expected_generation_digest: Some("sha256:gen42".to_owned()),
            max_degraded_retries: 0,
        };

        let input = RolloutTickInput {
            target_rev: Some("rev-wave31-paused-fenced".to_owned()),
            canary_plan: Some(three_wave_plan(300)),
            canary_events: vec![
                kiln_fleet_core::canary_rollout::RolloutEvent::Start { event_fence: 300 },
                kiln_fleet_core::canary_rollout::RolloutEvent::FenceAcquired { event_fence: 300 },
                kiln_fleet_core::canary_rollout::RolloutEvent::HostDeploySucceeded {
                    event_fence: 300,
                    wave_idx: 0,
                    host: "aspen2".to_owned(),
                },
                kiln_fleet_core::canary_rollout::RolloutEvent::WatchdogProbeReported {
                    event_fence: 300,
                    wave_idx: 0,
                    probe: healthy_aspen2_probe,
                    policy: Some(policy),
                },
                kiln_fleet_core::canary_rollout::RolloutEvent::AdvanceWave { event_fence: 300 },
            ],
            ..RolloutTickInput::default()
        };

        let report = fleet
            .dispatcher
            .autonomous_rollout_reconcile(&input, now_ms)?;
        let spec_plan = report
            .speculative_plan
            .as_ref()
            .ok_or("expected speculative plan")?;
        // Neither paused `aspen1` nor fenced `britton-desktop` may EVER be assigned as a builder.
        for job in &spec_plan.jobs {
            assert_ne!(
                job.assigned_builder, "aspen1",
                "paused aspen1 must be excluded from speculative dispatch"
            );
            assert_ne!(
                job.assigned_builder, "britton-desktop",
                "fenced britton-desktop must be excluded from speculative dispatch"
            );
            match job.target_arch {
                kiln_fleet_core::speculative_build::TargetArch::X86_64Linux => {
                    assert_eq!(job.assigned_builder, "aspen2");
                }
                kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux => {
                    assert_eq!(job.assigned_builder, "britton-mac-pro");
                }
            }
        }

        // Canary promotion onto Wave 1 (`aspen1`, paused) must halt fail-closed BEFORE deploy!
        let canary = report
            .canary_evaluation
            .as_ref()
            .ok_or("expected canary evaluation")?;
        assert_eq!(
            canary.pointer("/state/aborted_and_rolled_back/failed_wave"),
            Some(&serde_json::json!(1))
        );
        assert_eq!(
            canary.pointer("/state/aborted_and_rolled_back/failed_host"),
            Some(&serde_json::json!("aspen1"))
        );
        assert_eq!(
            canary.pointer("/live_fleet/blocked_hosts"),
            Some(&serde_json::json!(["aspen1"]))
        );
        let cmds = canary
            .get("commands")
            .and_then(serde_json::Value::as_array)
            .ok_or("missing commands array")?;
        assert!(
            !cmds.iter().any(|cmd| {
                cmd.pointer("/deploy_host/host")
                    .and_then(serde_json::Value::as_str)
                    == Some("aspen1")
            }),
            "paused aspen1 must never receive deploy_host"
        );

        // A canary rollout targeting fenced `britton-desktop` in Wave 0 halts fail-closed immediately.
        let fenced_plan = kiln_fleet_core::canary_rollout::RolloutPlan {
            rollout_id: "rollout-wave31-fenced".to_owned(),
            commit_sha: kiln_fleet_core::GitRevision::parse("rev-wave31-paused-fenced")
                .unwrap_or_else(|err| unreachable!("{err}")),
            fence_epoch: 400,
            waves: vec![kiln_fleet_core::canary_rollout::RolloutWave {
                name: "wave0-desktop".to_owned(),
                hosts: vec![kiln_fleet_core::canary_rollout::RolloutHostTarget {
                    host: "britton-desktop".to_owned(),
                    previous_generation: "/nix/var/nix/profiles/system-9-link".to_owned(),
                }],
                required_health_gates:
                    kiln_fleet_core::canary_rollout::HealthGate::standard_fleet_gates(),
                watchdog_timeout_ms: 60_000,
            }],
        };
        let fenced_report = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                canary_plan: Some(fenced_plan),
                canary_events: vec![
                    kiln_fleet_core::canary_rollout::RolloutEvent::Start { event_fence: 400 },
                    kiln_fleet_core::canary_rollout::RolloutEvent::FenceAcquired {
                        event_fence: 400,
                    },
                ],
                ..RolloutTickInput::default()
            },
            now_ms,
        )?;
        let fenced_canary = fenced_report
            .canary_evaluation
            .as_ref()
            .ok_or("expected fenced canary evaluation")?;
        assert_eq!(
            fenced_canary.pointer("/state/aborted_and_rolled_back/failed_host"),
            Some(&serde_json::json!("britton-desktop"))
        );
        assert_eq!(
            fenced_canary.pointer("/live_fleet/blocked_hosts"),
            Some(&serde_json::json!(["britton-desktop"]))
        );
        Ok(())
    }

    #[test]
    fn default_dispatcher_tick_is_noop_and_config_gated_tick_consumes_queued_rollout() -> TestResult
    {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        // Default Dispatcher has autonomous rollout disabled: tick is a clean no-op.
        assert!(!fleet.dispatcher.rollout_state().enabled);
        fleet.dispatcher.queue_rollout_tick_input(RolloutTickInput {
            target_rev: Some("rev-queued-tick".to_owned()),
            ..RolloutTickInput::default()
        });
        let _ = fleet.dispatcher.tick(now_ms)?;
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 0);
        assert!(fleet.dispatcher.last_speculative_rev().is_none());

        // Enabling autonomous rollout causes tick() to execute the queued rollout input cleanly.
        fleet.dispatcher.set_autonomous_rollout_enabled(true);
        let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
        assert_eq!(
            fleet.dispatcher.last_speculative_rev(),
            Some("rev-queued-tick")
        );

        // Re-queueing the same revision in a subsequent tick deduplicates cleanly.
        fleet.dispatcher.queue_rollout_tick_input(RolloutTickInput {
            target_rev: Some("rev-queued-tick".to_owned()),
            ..RolloutTickInput::default()
        });
        let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .speculative_dedup_skips_total,
            1
        );
        Ok(())
    }

    #[test]
    fn watched_checkout_symbolic_ref_advance_plans_once_per_commit_and_dedups_ticks() -> TestResult
    {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
        report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        let repo_dir = tempfile::tempdir()?;
        let git_dir = repo_dir.path().join(".git");
        std::fs::create_dir_all(git_dir.join("refs/heads"))?;
        let commit1 = "1111111111111111111111111111111111111111";
        let commit2 = "2222222222222222222222222222222222222222";
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

        fleet
            .dispatcher
            .set_watched_checkout(Some(repo_dir.path().to_path_buf()));
        assert_eq!(fleet.dispatcher.watched_checkout(), Some(repo_dir.path()));

        // Disabled autonomous rollout remains a clean no-op even when watched_checkout is set.
        let _ = fleet.dispatcher.tick(now_ms)?;
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 0);
        assert!(fleet.dispatcher.last_speculative_rev().is_none());

        // Tick 1 (enabled): detects commit1 via symbolic ref and plans speculative builds.
        fleet.dispatcher.set_autonomous_rollout_enabled(true);
        let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit1));
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .speculative_dedup_skips_total,
            0
        );

        // Tick 2 on same commit1: clean no-op dedup skip.
        let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit1));
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .speculative_dedup_skips_total,
            1
        );

        // Advance refs/heads/main to commit2 -> Tick 3 produces a fresh multi-arch plan!
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
        let report3 = fleet
            .dispatcher
            .observe_and_tick_checkout(repo_dir.path(), now_ms + 3_000)?;
        assert!(!report3.speculative_skipped_duplicate);
        assert_eq!(report3.target_rev.as_deref(), Some(commit2));
        let plan = report3
            .speculative_plan
            .as_ref()
            .ok_or("expected speculative plan for commit2")?;
        assert_eq!(plan.commit_sha, commit2);
        assert!(
            plan.jobs.iter().any(|job| job.target_arch
                == kiln_fleet_core::speculative_build::TargetArch::X86_64Linux)
        );
        assert!(plan.jobs.iter().any(|job| job.target_arch
            == kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux
            && job.assigned_builder == "britton-mac-pro"));
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit2));
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);
        assert_eq!(fleet.dispatcher.rollout_state().vcs_watch_errors_total, 0);
        Ok(())
    }

    #[test]
    fn watched_checkout_supports_worktree_gitdir_pointer_and_detached_head() -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        let root = tempfile::tempdir()?;
        let common_git = root.path().join("canonical/.git");
        let wt_git = common_git.join("worktrees/wave32-wt");
        let checkout = root.path().join("wt-checkout");
        std::fs::create_dir_all(common_git.join("refs/heads/wave32"))?;
        std::fs::create_dir_all(&wt_git)?;
        std::fs::create_dir_all(&checkout)?;

        let wt_commit1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let detached_commit2 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        std::fs::write(
            checkout.join(".git"),
            format!("gitdir: {}\n", wt_git.display()),
        )?;
        std::fs::write(wt_git.join("commondir"), "../..\n")?;
        std::fs::write(wt_git.join("HEAD"), "ref: refs/heads/wave32/feature\n")?;
        std::fs::write(
            common_git.join("refs/heads/wave32/feature"),
            format!("{wt_commit1}\n"),
        )?;

        fleet.dispatcher.set_autonomous_rollout_enabled(true);
        fleet
            .dispatcher
            .set_watched_checkout(Some(checkout.clone()));

        let _ = fleet.dispatcher.tick(now_ms)?;
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(wt_commit1));
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);

        // Switch worktree HEAD to detached commit SHA -> new plan triggers once.
        std::fs::write(wt_git.join("HEAD"), format!("{detached_commit2}\n"))?;
        let report_detached = fleet
            .dispatcher
            .observe_and_tick_checkout(&checkout, now_ms + 1_000)?;
        assert!(!report_detached.speculative_skipped_duplicate);
        assert_eq!(
            report_detached
                .speculative_plan
                .as_ref()
                .map(|plan| plan.commit_sha.as_str()),
            Some(detached_commit2)
        );
        assert_eq!(
            fleet.dispatcher.last_speculative_rev(),
            Some(detached_commit2)
        );
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);

        // Duplicate tick on detached HEAD skips cleanly.
        let report_dup = fleet
            .dispatcher
            .observe_and_tick_checkout(&checkout, now_ms + 2_000)?;
        assert!(report_dup.speculative_skipped_duplicate);
        assert!(report_dup.speculative_plan.is_none());
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .speculative_dedup_skips_total,
            1
        );
        Ok(())
    }

    #[test]
    fn watched_checkout_fails_closed_on_traversal_ref_and_oversized_head() -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        let repo_dir = tempfile::tempdir()?;
        let git_dir = repo_dir.path().join(".git");
        std::fs::create_dir_all(&git_dir)?;

        // 1. Path traversal in HEAD (`ref: ../../etc/passwd`) fails closed without panicking or dispatching.
        std::fs::write(git_dir.join("HEAD"), "ref: ../../etc/passwd\n")?;
        let traversal_res = fleet
            .dispatcher
            .observe_and_tick_checkout(repo_dir.path(), now_ms);
        assert!(
            traversal_res.is_err(),
            "traversal symbolic ref must fail closed"
        );
        assert!(fleet.dispatcher.last_speculative_rev().is_none());
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 0);
        assert_eq!(fleet.dispatcher.rollout_state().vcs_watch_errors_total, 1);

        // 2. Oversized HEAD file also fails closed cleanly inside Dispatcher::tick().
        let oversized = "f"
            .repeat(crate::orchestrate::runner::cycle::vcs_watch::MAX_VCS_CONTROL_FILE_BYTES + 64);
        std::fs::write(git_dir.join("HEAD"), oversized)?;
        fleet.dispatcher.set_autonomous_rollout_enabled(true);
        fleet
            .dispatcher
            .set_watched_checkout(Some(repo_dir.path().to_path_buf()));
        let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
        assert!(fleet.dispatcher.last_speculative_rev().is_none());
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 0);
        assert_eq!(fleet.dispatcher.rollout_state().vcs_watch_errors_total, 2);
        Ok(())
    }

    #[test]
    fn config_reload_dynamically_enables_updates_and_disables_vcs_watched_dispatcher_tick()
    -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
        report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        // 1. Defaults are false / None with zero surprise side effects on tick().
        let initial = fleet.service.live_policy_snapshot();
        assert!(!initial.autonomous_rollout_enabled);
        assert_eq!(initial.autonomous_rollout_checkout, None);
        assert!(!fleet.dispatcher.rollout_state().enabled);
        assert_eq!(fleet.dispatcher.watched_checkout(), None);

        let repo_dir = tempfile::tempdir()?;
        let git_dir = repo_dir.path().join(".git");
        std::fs::create_dir_all(git_dir.join("refs/heads"))?;
        let commit1 = "cccccccccccccccccccccccccccccccccccccccc";
        let commit2 = "dddddddddddddddddddddddddddddddddddddddd";
        let commit3 = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

        // 2. Invalid checkout paths on POST /v1/config/reload fail closed with HTTP 400.
        let principal = super::coordinator_principal(&fleet.service.config.machine);
        for bad_checkout in ["relative/path", "/tmp/../etc", "/tmp/bad\0path", ""] {
            let req = crate::http::Request::new(
                "POST".to_owned(),
                "/v1/config/reload".to_owned(),
                None,
                serde_json::to_vec(&serde_json::json!({
                    "autonomous_rollout_enabled": true,
                    "autonomous_rollout_checkout": bad_checkout
                }))?,
            );
            let resp = fleet
                .service
                .route_with_principal(&principal, &req, now_ms + 100);
            assert_eq!(
                resp.status, 400,
                "expected HTTP 400 for invalid checkout {bad_checkout:?}, got {}: {}",
                resp.status, resp.body
            );
            assert_eq!(fleet.service.live_policy_snapshot().generation, 0);
        }

        // 3. Valid POST /v1/config/reload enables VCS-watched rollout; next tick detects commit1!
        let reload_on = route_operator_post(
            &fleet.service,
            "/v1/config/reload",
            &serde_json::json!({
                "autonomous_rollout_enabled": true,
                "autonomous_rollout_checkout": repo_dir.path().to_string_lossy()
            }),
            now_ms + 500,
        )?;
        assert_eq!(
            reload_on.pointer("/policy/autonomous_rollout_enabled"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            reload_on.pointer("/policy/autonomous_rollout_checkout"),
            Some(&serde_json::json!(repo_dir.path().to_string_lossy()))
        );
        let snap1 = fleet.service.live_policy_snapshot();
        assert_eq!(snap1.generation, 1);
        assert!(snap1.autonomous_rollout_enabled);
        assert_eq!(
            snap1.autonomous_rollout_checkout.as_deref(),
            Some(repo_dir.path().to_string_lossy().as_ref())
        );

        let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
        assert!(fleet.dispatcher.rollout_state().enabled);
        assert_eq!(fleet.dispatcher.watched_checkout(), Some(repo_dir.path()));
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit1));
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);

        // Duplicate tick on commit1 deduplicates cleanly.
        let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .speculative_dedup_skips_total,
            1
        );

        // 4. Reload disables rollout dynamically -> advancing HEAD to commit2 does NOT plan.
        let _ = route_operator_post(
            &fleet.service,
            "/v1/config/reload",
            &serde_json::json!({ "autonomous_rollout_enabled": false }),
            now_ms + 2_500,
        )?;
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
        let _ = fleet.dispatcher.tick(now_ms + 3_000)?;
        assert!(!fleet.dispatcher.rollout_state().enabled);
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit1));
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);

        // 5. Re-enabling preserves checkout and picks up commit2 on the very next tick.
        let _ = route_operator_post(
            &fleet.service,
            "/v1/config/reload",
            &serde_json::json!({ "autonomous_rollout_enabled": true }),
            now_ms + 3_500,
        )?;
        let _ = fleet.dispatcher.tick(now_ms + 4_000)?;
        assert!(fleet.dispatcher.rollout_state().enabled);
        assert_eq!(fleet.dispatcher.watched_checkout(), Some(repo_dir.path()));
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit2));
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);

        // 6. Clearing checkout to null keeps enabled=true for queued intents only.
        let _ = route_operator_post(
            &fleet.service,
            "/v1/config/reload",
            &serde_json::json!({ "autonomous_rollout_checkout": null }),
            now_ms + 4_500,
        )?;
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit3}\n"))?;
        let _ = fleet.dispatcher.tick(now_ms + 5_000)?;
        assert!(fleet.dispatcher.rollout_state().enabled);
        assert_eq!(fleet.dispatcher.watched_checkout(), None);
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit2));
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);

        fleet.dispatcher.queue_rollout_tick_input(RolloutTickInput {
            target_rev: Some(commit3.to_owned()),
            ..RolloutTickInput::default()
        });
        let _ = fleet.dispatcher.tick(now_ms + 6_000)?;
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit3));
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 3);
        Ok(())
    }

    #[test]
    fn live_watchdog_probe_http_ingestion_drains_into_dispatcher_tick_for_rollback_advance_and_hold()
    -> TestResult {
        const ASPEN2_GEN_DIGEST: &str =
            "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2";
        // Verbatim JSON emitted by `canary-cutover-aspen2.nu --probe-only --json`
        // against pre-cutover `aspen2`.
        const PRE_CUTOVER_ASPEN2_PROBE_JSON: &str = r#"{
  "host": "aspen2",
  "systemd_units_active": false,
  "failed_units": [],
  "creds_agent_healthy": false,
  "vault_unsealed": false,
  "tailscale_reachable": true,
  "generation_digest": "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2",
  "probe_age_secs": 0,
  "max_probe_age_secs": 60
}"#;

        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        let principal = super::coordinator_principal(&fleet.service.config.machine);

        // 1. POST verbatim pre-cutover probe to POST /v1/fleet/watchdog-probe.
        let pre_req = crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/watchdog-probe".to_owned(),
            None,
            PRE_CUTOVER_ASPEN2_PROBE_JSON.as_bytes().to_vec(),
        );
        let pre_resp = fleet
            .service
            .route_with_principal(&principal, &pre_req, now_ms);
        assert_eq!(
            pre_resp.status, 200,
            "pre-cutover probe POST failed: {}",
            pre_resp.body
        );
        assert_eq!(pre_resp.body.get("stored"), Some(&serde_json::json!(true)));
        assert_eq!(
            pre_resp.body.get("host"),
            Some(&serde_json::json!("aspen2"))
        );
        assert_eq!(
            pre_resp.body.pointer("/evaluation/action"),
            Some(&serde_json::json!("auto_rollback"))
        );
        assert_eq!(
            pre_resp.body.pointer("/evaluation/outcome"),
            Some(&serde_json::json!("failed"))
        );

        // GET /v1/fleet/watchdog-probes reflects the stored probe immediately.
        let get_req = crate::http::Request::new(
            "GET".to_owned(),
            "/v1/fleet/watchdog-probes".to_owned(),
            None,
            Vec::new(),
        );
        let get_resp = fleet
            .service
            .route_with_principal(&principal, &get_req, now_ms + 10);
        assert_eq!(get_resp.status, 200);
        assert_eq!(get_resp.body.get("count"), Some(&serde_json::json!(1)));
        assert_eq!(
            get_resp.body.pointer("/probes/0/probe/host"),
            Some(&serde_json::json!("aspen2"))
        );
        assert_eq!(
            get_resp.body.pointer("/probes/0/evaluation/action"),
            Some(&serde_json::json!("auto_rollback"))
        );
        assert_eq!(fleet.service.latest_watchdog_probes().len(), 1);

        // While autonomous rollout is disabled, Dispatcher::tick does NOT drain probes.
        assert!(!fleet.dispatcher.rollout_state().enabled);
        let _ = fleet.dispatcher.tick(now_ms + 500)?;
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .watchdog_probes_evaluated_total,
            0
        );

        // Enabling autonomous rollout causes the very next Dispatcher::tick to
        // drain the ingested probe and record AutoRollback in AutonomousRolloutState!
        fleet.dispatcher.set_autonomous_rollout_enabled(true);
        let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
        let state_after_pre = fleet.dispatcher.rollout_state();
        assert_eq!(state_after_pre.watchdog_probes_evaluated_total, 1);
        assert_eq!(state_after_pre.watchdog_rollbacks_total, 1);
        assert_eq!(state_after_pre.watchdog_advances_total, 0);
        assert_eq!(state_after_pre.recent_watchdog_evaluations.len(), 1);
        assert_eq!(
            state_after_pre
                .recent_watchdog_evaluations
                .back()
                .map(|eval| (&eval.host, eval.action)),
            Some((
                &"aspen2".to_owned(),
                kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback
            ))
        );

        // Subsequent tick without new probes is a clean no-op (no double drain).
        let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .watchdog_probes_evaluated_total,
            1
        );

        // 2. POST healthy post-cutover aspen2 probe -> triggers AdvanceNextWave on next tick!
        let healthy_body = serde_json::json!({
            "host": "aspen2",
            "systemd_units_active": true,
            "failed_units": [],
            "creds_agent_healthy": true,
            "vault_unsealed": true,
            "tailscale_reachable": true,
            "generation_digest": ASPEN2_GEN_DIGEST,
            "expected_generation_digest": ASPEN2_GEN_DIGEST,
            "probe_age_secs": 0,
            "max_probe_age_secs": 60
        });
        let post_resp = route_operator_post(
            &fleet.service,
            "/v1/fleet/watchdog-probe",
            &healthy_body,
            now_ms + 3_000,
        )?;
        assert_eq!(post_resp.get("stored"), Some(&serde_json::json!(true)));
        assert_eq!(
            post_resp.pointer("/evaluation/action"),
            Some(&serde_json::json!("advance_next_wave"))
        );
        let _ = fleet.dispatcher.tick(now_ms + 4_000)?;
        let state_after_healthy = fleet.dispatcher.rollout_state();
        assert_eq!(state_after_healthy.watchdog_probes_evaluated_total, 2);
        assert_eq!(state_after_healthy.watchdog_rollbacks_total, 1);
        assert_eq!(state_after_healthy.watchdog_advances_total, 1);
        assert_eq!(
            state_after_healthy
                .recent_watchdog_evaluations
                .back()
                .map(|eval| (&eval.host, eval.action)),
            Some((
                &"aspen2".to_owned(),
                kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AdvanceNextWave
            ))
        );

        // 3. POST envelope `{ "probe": ..., "policy": ... }` with transient degraded state -> HoldAndRetry.
        let hold_envelope = serde_json::json!({
            "probe": {
                "host": "aspen1",
                "systemd_units_active": false,
                "failed_units": ["onix-creds-agent.service"],
                "creds_agent_healthy": false,
                "vault_unsealed": true,
                "tailscale_reachable": true,
                "generation_digest": "sha256:gen53",
                "probe_age_secs": 4,
                "retry_attempt": 0
            },
            "policy": {
                "max_probe_age_secs": 60,
                "expected_generation_digest": "sha256:gen53",
                "max_degraded_retries": 2
            }
        });
        let hold_resp = route_operator_post(
            &fleet.service,
            "/v1/fleet/watchdog-probe",
            &hold_envelope,
            now_ms + 5_000,
        )?;
        assert_eq!(
            hold_resp.pointer("/evaluation/action"),
            Some(&serde_json::json!({
                "hold_and_retry": {
                    "next_attempt": 1,
                    "remaining_retries": 1
                }
            }))
        );
        let _ = fleet.dispatcher.tick(now_ms + 6_000)?;
        let state_after_hold = fleet.dispatcher.rollout_state();
        assert_eq!(state_after_hold.watchdog_probes_evaluated_total, 3);
        assert_eq!(state_after_hold.watchdog_holds_total, 1);
        assert_eq!(
            state_after_hold
                .recent_watchdog_evaluations
                .back()
                .map(|eval| (&eval.host, eval.action)),
            Some((
                &"aspen1".to_owned(),
                kiln_fleet_core::canary_rollout::WatchdogRolloutAction::HoldAndRetry {
                    next_attempt: 1,
                    remaining_retries: 1,
                }
            ))
        );

        // 4. Bounded WatchdogProbeInbox enforces MAX_INGESTED_WATCHDOG_PROBES by evicting oldest hosts.
        let cap = crate::gateway::core::MAX_INGESTED_WATCHDOG_PROBES;
        for idx in 0..(cap + 5) {
            let probe = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
                host: format!("bounded-host-{idx:03}"),
                systemd_units_active: true,
                failed_units: Vec::new(),
                creds_agent_healthy: true,
                vault_unsealed: true,
                tailscale_reachable: true,
                generation_digest: None,
                expected_generation_digest: None,
                probe_age_secs: 1,
                max_probe_age_secs: None,
                retry_attempt: 0,
            };
            let _ = fleet
                .service
                .record_watchdog_probe(probe, None, now_ms + 10_000 + idx as u64);
        }
        let latest = fleet.service.latest_watchdog_probes();
        assert_eq!(latest.len(), cap);
        assert!(
            !latest
                .iter()
                .any(|(probe, _, _)| probe.host == "bounded-host-000"),
            "oldest host must be evicted once cap is exceeded"
        );
        assert!(
            latest
                .iter()
                .any(|(probe, _, _)| probe.host == format!("bounded-host-{:03}", cap + 4)),
            "newest host must be retained"
        );
        let drained = fleet.service.drain_watchdog_probes();
        assert_eq!(drained.len(), cap);
        assert!(fleet.service.drain_watchdog_probes().is_empty());
        Ok(())
    }

    fn route_operator_get(
        service: &crate::api::Service,
        path: &str,
        now_ms: u64,
    ) -> TestResult<serde_json::Value> {
        let principal = super::coordinator_principal(&service.config.machine);
        let req = crate::http::Request::new("GET".to_owned(), path.to_owned(), None, Vec::new());
        let resp = service.route_with_principal(&principal, &req, now_ms);
        if !(200..300).contains(&resp.status) {
            return Err(format!("GET {path} failed ({}): {}", resp.status, resp.body).into());
        }
        Ok(resp.body)
    }

    #[test]
    fn speculative_work_bridge_emits_deterministic_multi_arch_tickets_and_dedups_repeat_ticks()
    -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
        report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        // Default mode must be DryRunPlanOnly.
        assert_eq!(
            fleet.dispatcher.speculative_admission_mode(),
            SpeculativeAdmissionMode::DryRunPlanOnly
        );

        let rev = "rev-wave35-multi-arch-001";
        let input = RolloutTickInput {
            target_rev: Some(rev.to_owned()),
            ..RolloutTickInput::default()
        };

        // Tick 1: emits distinct deterministic tickets for x86_64-linux and aarch64-linux.
        let report1 = fleet
            .dispatcher
            .autonomous_rollout_reconcile(&input, now_ms)?;
        assert!(!report1.speculative_skipped_duplicate);
        assert_eq!(report1.speculative_work_tickets.len(), 2);

        let x86_ticket = report1
            .speculative_work_tickets
            .first()
            .ok_or("expected x86_64-linux ticket")?;
        let arm_ticket = report1
            .speculative_work_tickets
            .get(1)
            .ok_or("expected aarch64-linux ticket")?;

        assert_eq!(
            x86_ticket.ticket_key,
            format!("onixcomputer/onix-core:{rev}:x86_64-linux")
        );
        assert_eq!(x86_ticket.commit_sha.as_str(), rev);
        assert_eq!(
            x86_ticket.arch,
            kiln_fleet_core::speculative_build::TargetArch::X86_64Linux
        );
        assert!(!x86_ticket.assigned_builder.is_empty());
        assert!(x86_ticket.target_attr.starts_with(".#nixosConfigurations."));
        assert!(!x86_ticket.iroh_peers.is_empty());
        assert!(x86_ticket.dry_run);
        assert!(!x86_ticket.admitted);
        assert!(!x86_ticket.dedup_skipped);
        assert!(x86_ticket.work_id.is_none());
        assert!(x86_ticket.admission_error.is_none());

        assert_eq!(
            arm_ticket.ticket_key,
            format!("onixcomputer/onix-core:{rev}:aarch64-linux")
        );
        assert_eq!(arm_ticket.commit_sha.as_str(), rev);
        assert_eq!(
            arm_ticket.arch,
            kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux
        );
        assert_eq!(arm_ticket.assigned_builder, "britton-mac-pro");
        assert_eq!(
            arm_ticket.target_attr,
            ".#nixosConfigurations.britton-mac-pro.config.system.build.toplevel"
        );
        assert_eq!(
            arm_ticket.iroh_peers,
            vec!["3333333333333333333333333333333333333333333333333333333333333333".to_owned()]
        );
        assert!(arm_ticket.dry_run);
        assert!(!arm_ticket.admitted);
        assert!(!arm_ticket.dedup_skipped);

        // JSON serialization round-trip preserves SpeculativeWorkTicket losslessly.
        let encoded = serde_json::to_string(arm_ticket)?;
        let decoded: SpeculativeWorkTicket = serde_json::from_str(&encoded)?;
        assert_eq!(&decoded, arm_ticket);

        let state1 = fleet.dispatcher.rollout_state();
        assert_eq!(state1.recent_work_tickets().len(), 2);
        assert_eq!(state1.dedup_ring_len(), 2);
        assert_eq!(state1.work_tickets_admitted_total, 0);
        assert_eq!(state1.work_tickets_dedup_skipped_total, 0);

        // DryRunPlanOnly must NEVER mutate Service work queue.
        let work_after_dry = route_operator_get(&fleet.service, "/v1/work", now_ms + 100)?;
        assert_eq!(
            work_after_dry.get("work_total"),
            Some(&serde_json::json!(0))
        );

        // Tick 2 on the SAME commit deduplicates cleanly (`dedup_skipped` increments, 0 admissions).
        let report2 = fleet
            .dispatcher
            .autonomous_rollout_reconcile(&input, now_ms + 5_000)?;
        assert!(report2.speculative_skipped_duplicate);
        assert_eq!(report2.speculative_work_tickets.len(), 2);
        for ticket in &report2.speculative_work_tickets {
            assert!(ticket.dry_run);
            assert!(!ticket.admitted);
            assert!(ticket.dedup_skipped);
        }
        let state2 = fleet.dispatcher.rollout_state();
        assert_eq!(state2.work_tickets_admitted_total, 0);
        assert_eq!(state2.work_tickets_dedup_skipped_total, 2);
        assert_eq!(state2.recent_work_tickets().len(), 2);
        Ok(())
    }

    #[test]
    fn watched_checkout_advance_generates_fresh_tickets_while_preserving_commit1_in_dedup_ring()
    -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
        report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        let repo_dir = tempfile::tempdir()?;
        let git_dir = repo_dir.path().join(".git");
        std::fs::create_dir_all(git_dir.join("refs/heads"))?;
        let commit1 = "1111111111111111111111111111111111111111";
        let commit2 = "2222222222222222222222222222222222222222";
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

        fleet.dispatcher.set_autonomous_rollout_enabled(true);
        fleet
            .dispatcher
            .set_watched_checkout(Some(repo_dir.path().to_path_buf()));

        // Tick 1: observes commit1 -> records 2 tickets in dedup ring and history.
        let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
        let c1_x86 = SpeculativeWorkAdmissionBridge::ticket_key(
            "onixcomputer/onix-core",
            commit1,
            kiln_fleet_core::speculative_build::TargetArch::X86_64Linux,
        );
        let c1_arm = SpeculativeWorkAdmissionBridge::ticket_key(
            "onixcomputer/onix-core",
            commit1,
            kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux,
        );
        assert!(
            fleet
                .dispatcher
                .rollout_state()
                .has_dedup_ticket_key(&c1_x86)
        );
        assert!(
            fleet
                .dispatcher
                .rollout_state()
                .has_dedup_ticket_key(&c1_arm)
        );
        assert_eq!(
            fleet.dispatcher.rollout_state().recent_work_tickets().len(),
            2
        );

        // Tick 2 on same commit1: dedup_skipped increments by 2.
        let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .work_tickets_dedup_skipped_total,
            2
        );

        // Advance checkout to commit2 -> generates fresh tickets while preserving commit1 in ring!
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
        let report2 = fleet
            .dispatcher
            .observe_and_tick_checkout(repo_dir.path(), now_ms + 3_000)?;
        assert_eq!(report2.speculative_work_tickets.len(), 2);
        assert!(
            report2
                .speculative_work_tickets
                .iter()
                .all(|ticket| ticket.commit_sha.as_str() == commit2 && !ticket.dedup_skipped)
        );
        let c2_x86 = SpeculativeWorkAdmissionBridge::ticket_key(
            "onixcomputer/onix-core",
            commit2,
            kiln_fleet_core::speculative_build::TargetArch::X86_64Linux,
        );
        let c2_arm = SpeculativeWorkAdmissionBridge::ticket_key(
            "onixcomputer/onix-core",
            commit2,
            kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux,
        );
        let state_after_c2 = fleet.dispatcher.rollout_state();
        assert_eq!(state_after_c2.dedup_ring_len(), 4);
        assert_eq!(state_after_c2.recent_work_tickets().len(), 4);
        assert!(state_after_c2.has_dedup_ticket_key(&c1_x86));
        assert!(state_after_c2.has_dedup_ticket_key(&c1_arm));
        assert!(state_after_c2.has_dedup_ticket_key(&c2_x86));
        assert!(state_after_c2.has_dedup_ticket_key(&c2_arm));

        // Re-observing commit1 after commit2 MUST still deduplicate via the bounded ring!
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;
        let report_reobserved = fleet
            .dispatcher
            .observe_and_tick_checkout(repo_dir.path(), now_ms + 4_000)?;
        assert!(!report_reobserved.speculative_skipped_duplicate);
        assert_eq!(report_reobserved.speculative_work_tickets.len(), 2);
        for ticket in &report_reobserved.speculative_work_tickets {
            assert_eq!(ticket.commit_sha.as_str(), commit1);
            assert!(ticket.dedup_skipped);
            assert!(!ticket.admitted);
        }
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .work_tickets_dedup_skipped_total,
            4
        );
        assert_eq!(
            fleet.dispatcher.rollout_state().recent_work_tickets().len(),
            4
        );

        // Verify bounded dedup ring & history strictly enforce MAX_ADMITTED_SPECULATIVE_TICKETS.
        for idx in 0..(MAX_ADMITTED_SPECULATIVE_TICKETS / 2 + 10) {
            let rev = format!("rev-bound-{idx:04}");
            let _ = fleet.dispatcher.autonomous_rollout_reconcile(
                &RolloutTickInput {
                    target_rev: Some(rev),
                    ..RolloutTickInput::default()
                },
                now_ms + 10_000 + idx as u64,
            )?;
        }
        let bounded_state = fleet.dispatcher.rollout_state();
        assert_eq!(
            bounded_state.dedup_ring_len(),
            MAX_ADMITTED_SPECULATIVE_TICKETS
        );
        assert_eq!(
            bounded_state.recent_work_tickets().len(),
            MAX_ADMITTED_SPECULATIVE_TICKETS
        );
        assert!(
            !bounded_state.has_dedup_ticket_key(&c1_x86),
            "oldest keys must evict FIFO once ring reaches MAX_ADMITTED_SPECULATIVE_TICKETS"
        );
        Ok(())
    }

    #[test]
    fn paused_fenced_and_offline_builders_never_receive_speculative_work_tickets() -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        // Report aspen1, aspen2, britton-desktop, britton-mac-pro healthy first.
        report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
        report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        // Pause aspen1 and fence britton-desktop via active Kiln claim.
        let _ = route_operator_post(
            &fleet.service,
            "/v1/machines/aspen1/pause",
            &serde_json::json!({ "reason": "maintenance window" }),
            now_ms,
        )?;
        let _ = route_operator_post(
            &fleet.service,
            "/v1/claims",
            &serde_json::json!({
                "scope": "britton-desktop system",
                "purpose": "manual deploy hold",
                "tool": "onix-deploy",
                "session": "deploy-fence-wave35",
                "lease_minutes": 15
            }),
            now_ms,
        )?;

        let report1 = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                target_rev: Some("rev-wave35-partial-degraded".to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 1_000,
        )?;
        assert_eq!(report1.speculative_work_tickets.len(), 2);
        let x86_ticket = report1
            .speculative_work_tickets
            .iter()
            .find(|t| t.arch == kiln_fleet_core::speculative_build::TargetArch::X86_64Linux)
            .ok_or("expected x86_64-linux ticket on healthy aspen2")?;
        assert_eq!(x86_ticket.assigned_builder, "aspen2");
        assert_eq!(
            x86_ticket.iroh_peers,
            vec!["2222222222222222222222222222222222222222222222222222222222222222".to_owned()]
        );
        for ticket in &report1.speculative_work_tickets {
            assert_ne!(ticket.assigned_builder, "aspen1");
            assert_ne!(ticket.assigned_builder, "britton-desktop");
        }

        // Now pause aspen2 as well -> ZERO healthy unpaused unfenced x86_64 builders remain!
        let _ = route_operator_post(
            &fleet.service,
            "/v1/machines/aspen2/pause",
            &serde_json::json!({ "reason": "canary hold" }),
            now_ms + 2_000,
        )?;
        let report2 = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                target_rev: Some("rev-wave35-no-x86-builders".to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 3_000,
        )?;
        // Only aarch64-linux (britton-mac-pro) may receive a ticket!
        assert_eq!(report2.speculative_work_tickets.len(), 1);
        let only_ticket = report2
            .speculative_work_tickets
            .first()
            .ok_or("expected aarch64-linux ticket")?;
        assert_eq!(
            only_ticket.arch,
            kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux
        );
        assert_eq!(only_ticket.assigned_builder, "britton-mac-pro");

        // Fresh fleet where x86_64 hosts are offline (never reported healthy) and only
        // britton-mac-pro is online: offline builders never receive work tickets.
        let mut offline_fleet = spawn_multi_arch_dispatcher()?;
        report_healthy_host(
            &offline_fleet.service,
            "britton-mac-pro",
            "base-rev",
            18,
            now_ms,
        )?;
        let offline_report = offline_fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                target_rev: Some("rev-wave35-offline-x86".to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 4_000,
        )?;
        assert_eq!(offline_report.speculative_work_tickets.len(), 1);
        assert_eq!(
            offline_report
                .speculative_work_tickets
                .first()
                .map(|t| (t.arch, t.assigned_builder.as_str())),
            Some((
                kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux,
                "britton-mac-pro"
            ))
        );
        Ok(())
    }

    #[test]
    fn dry_run_default_never_mutates_service_work_queue_while_admit_mode_is_idempotent_and_fail_closed()
    -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
        report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        // 1. DryRunPlanOnly default: generates tickets with ZERO mutations to Service work queue.
        let dry_report = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                target_rev: Some("rev-wave35-dry-only".to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 1_000,
        )?;
        assert_eq!(dry_report.speculative_work_tickets.len(), 2);
        assert!(
            dry_report
                .speculative_work_tickets
                .iter()
                .all(|t| t.dry_run && !t.admitted && !t.dedup_skipped)
        );
        let work_after_dry = route_operator_get(&fleet.service, "/v1/work", now_ms + 1_100)?;
        assert_eq!(
            work_after_dry.get("work_total"),
            Some(&serde_json::json!(0))
        );
        assert_eq!(
            fleet.dispatcher.rollout_state().work_tickets_admitted_total,
            0
        );

        // 2. Explicit opt-in AdmitToFleetWork cleanly admits non-duplicate work items into Service!
        fleet
            .dispatcher
            .set_speculative_admission_mode(SpeculativeAdmissionMode::AdmitToFleetWork);
        assert_eq!(
            fleet.dispatcher.speculative_admission_mode(),
            SpeculativeAdmissionMode::AdmitToFleetWork
        );

        let rev_admit = "rev-wave35-admit-001";
        let admit_report = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                target_rev: Some(rev_admit.to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 2_000,
        )?;
        assert_eq!(admit_report.speculative_work_tickets.len(), 2);
        for ticket in &admit_report.speculative_work_tickets {
            assert!(!ticket.dry_run);
            assert!(ticket.admitted);
            assert!(!ticket.dedup_skipped);
            assert!(ticket.work_id.is_some());
            assert!(ticket.admission_error.is_none());
        }
        assert_eq!(
            fleet.dispatcher.rollout_state().work_tickets_admitted_total,
            2
        );

        let work_after_admit = route_operator_get(&fleet.service, "/v1/work", now_ms + 2_100)?;
        assert_eq!(
            work_after_admit.get("work_total"),
            Some(&serde_json::json!(2))
        );

        // 3. Immediate repeat on rev_admit deduplicates cleanly with ZERO new work items.
        let repeat_report = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                target_rev: Some(rev_admit.to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 3_000,
        )?;
        assert_eq!(repeat_report.speculative_work_tickets.len(), 2);
        assert!(
            repeat_report
                .speculative_work_tickets
                .iter()
                .all(|t| !t.dry_run && !t.admitted && t.dedup_skipped)
        );
        assert_eq!(
            fleet.dispatcher.rollout_state().work_tickets_admitted_total,
            2
        );
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .work_tickets_dedup_skipped_total,
            2
        );
        let work_after_repeat = route_operator_get(&fleet.service, "/v1/work", now_ms + 3_100)?;
        assert_eq!(
            work_after_repeat.get("work_total"),
            Some(&serde_json::json!(2))
        );

        // 4. Fresh Dispatcher sharing the same Service (simulating restart with empty in-memory ring)
        //    converges idempotently via Service's durable SQLite duplicate detection!
        let mut restarted_dispatcher = Dispatcher::new(std::sync::Arc::clone(&fleet.service))?;
        restarted_dispatcher.set_pressure_sampling_enabled(false);
        restarted_dispatcher
            .set_speculative_admission_mode(SpeculativeAdmissionMode::AdmitToFleetWork);
        let restart_report = restarted_dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                target_rev: Some(rev_admit.to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 4_000,
        )?;
        assert_eq!(restart_report.speculative_work_tickets.len(), 2);
        assert!(
            restart_report
                .speculative_work_tickets
                .iter()
                .all(|t| !t.dry_run && !t.admitted && t.dedup_skipped && t.work_id.is_some())
        );
        assert_eq!(
            restarted_dispatcher
                .rollout_state()
                .work_tickets_admitted_total,
            0
        );
        assert_eq!(
            restarted_dispatcher
                .rollout_state()
                .work_tickets_dedup_skipped_total,
            2
        );
        let work_after_restart = route_operator_get(&fleet.service, "/v1/work", now_ms + 4_100)?;
        assert_eq!(
            work_after_restart.get("work_total"),
            Some(&serde_json::json!(2))
        );

        // 5. Unenrolled repository fails closed without panicking or losing prior dedup ring safety!
        let err_report = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                repo: Some("unenrolled/external-repo".to_owned()),
                target_rev: Some("rev-wave35-unenrolled".to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 5_000,
        )?;
        assert_eq!(err_report.speculative_work_tickets.len(), 2);
        for ticket in &err_report.speculative_work_tickets {
            assert!(!ticket.dry_run);
            assert!(!ticket.admitted);
            assert!(!ticket.dedup_skipped);
            assert!(
                ticket.admission_error.is_some(),
                "expected fail-closed admission_error for unenrolled repo"
            );
        }
        assert_eq!(
            fleet
                .dispatcher
                .rollout_state()
                .work_tickets_admission_errors_total,
            2
        );
        // Prior rev_admit keys MUST remain protected in the dedup ring!
        let recheck_admit = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                target_rev: Some(rev_admit.to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 6_000,
        )?;
        assert_eq!(recheck_admit.speculative_work_tickets.len(), 2);
        assert!(
            recheck_admit
                .speculative_work_tickets
                .iter()
                .all(|t| !t.admitted && t.dedup_skipped)
        );
        let work_final = route_operator_get(&fleet.service, "/v1/work", now_ms + 6_100)?;
        assert_eq!(work_final.get("work_total"), Some(&serde_json::json!(2)));
        Ok(())
    }

    #[test]
    fn config_reload_dynamically_switches_speculative_admission_mode_without_restart() -> TestResult
    {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_770_000_000_000;
        report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
        report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        let repo_dir = tempfile::tempdir()?;
        let git_dir = repo_dir.path().join(".git");
        std::fs::create_dir_all(git_dir.join("refs/heads"))?;
        let commit1 = "1010101010101010101010101010101010101010";
        let commit2 = "2020202020202020202020202020202020202020";
        let commit3 = "3030303030303030303030303030303030303030";
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

        // 1. Default admission mode is DryRunPlanOnly.
        assert_eq!(
            fleet
                .service
                .live_policy_snapshot()
                .speculative_admission_mode,
            SpeculativeAdmissionMode::DryRunPlanOnly
        );
        assert_eq!(
            fleet.dispatcher.speculative_admission_mode(),
            SpeculativeAdmissionMode::DryRunPlanOnly
        );

        // 2. Enable rollout without changing speculative_admission_mode -> plans dry-run only.
        let _ = route_operator_post(
            &fleet.service,
            "/v1/config/reload",
            &serde_json::json!({
                "autonomous_rollout_enabled": true,
                "autonomous_rollout_checkout": repo_dir.path().to_string_lossy()
            }),
            now_ms + 500,
        )?;
        let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
        assert_eq!(
            fleet.dispatcher.speculative_admission_mode(),
            SpeculativeAdmissionMode::DryRunPlanOnly
        );
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit1));
        assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
        assert_eq!(
            fleet.dispatcher.rollout_state().work_tickets_admitted_total,
            0
        );
        let work_after_dry = route_operator_get(&fleet.service, "/v1/work", now_ms + 1_100)?;
        assert_eq!(
            work_after_dry.get("work_total"),
            Some(&serde_json::json!(0))
        );

        // 3. Hot-reload speculative_admission_mode to admit_to_fleet_work without restart.
        let reload_admit = route_operator_post(
            &fleet.service,
            "/v1/config/reload",
            &serde_json::json!({
                "speculative_admission_mode": "admit_to_fleet_work"
            }),
            now_ms + 1_500,
        )?;
        assert_eq!(
            reload_admit.pointer("/policy/speculative_admission_mode"),
            Some(&serde_json::json!("admit_to_fleet_work"))
        );
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
        let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
        assert_eq!(
            fleet.dispatcher.speculative_admission_mode(),
            SpeculativeAdmissionMode::AdmitToFleetWork
        );
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit2));
        assert_eq!(
            fleet.dispatcher.rollout_state().work_tickets_admitted_total,
            2
        );
        let work_after_admit = route_operator_get(&fleet.service, "/v1/work", now_ms + 2_100)?;
        assert_eq!(
            work_after_admit.get("work_total"),
            Some(&serde_json::json!(2))
        );

        // 4. Hot-reload back to dry_run_plan_only -> next commit plans without mutating work queue.
        let reload_dry = route_operator_post(
            &fleet.service,
            "/v1/config/reload",
            &serde_json::json!({
                "speculative_admission_mode": "dry_run_plan_only"
            }),
            now_ms + 2_500,
        )?;
        assert_eq!(
            reload_dry.pointer("/policy/speculative_admission_mode"),
            Some(&serde_json::json!("dry_run_plan_only"))
        );
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit3}\n"))?;
        let _ = fleet.dispatcher.tick(now_ms + 3_000)?;
        assert_eq!(
            fleet.dispatcher.speculative_admission_mode(),
            SpeculativeAdmissionMode::DryRunPlanOnly
        );
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit3));
        assert_eq!(
            fleet.dispatcher.rollout_state().work_tickets_admitted_total,
            2
        );
        let work_after_back_to_dry =
            route_operator_get(&fleet.service, "/v1/work", now_ms + 3_100)?;
        assert_eq!(
            work_after_back_to_dry.get("work_total"),
            Some(&serde_json::json!(2))
        );
        Ok(())
    }

    #[test]
    fn rollout_loop_publishes_live_snapshot_to_service_across_ticks() -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_780_000_000_000_u64;
        let commit1 = "1234567890abcdef1234567890abcdef12345678";
        let commit2 = "abcdef1234567890abcdef1234567890abcdef12";

        // Before any ticks, Service holds a clean zeroed snapshot with capacity 128.
        let initial = fleet.service.rollout_loop_snapshot();
        assert_eq!(initial.ticks_total, 0);
        assert_eq!(initial.last_tick_ms, None);
        assert_eq!(initial.last_observed_head, None);
        assert_eq!(initial.speculative_tickets_planned_total, 0);
        assert_eq!(initial.speculative_tickets_admitted_total, 0);
        assert_eq!(initial.speculative_tickets_deduped_total, 0);
        assert_eq!(initial.dedup_ring_len, 0);
        assert_eq!(
            initial.dedup_ring_capacity,
            MAX_ADMITTED_SPECULATIVE_TICKETS
        );
        assert_eq!(initial.watchdog_probes_drained_total, 0);
        assert_eq!(initial.watchdog_advances_total, 0);
        assert_eq!(initial.watchdog_rollbacks_total, 0);
        assert_eq!(initial.last_watchdog_outcome, None);
        assert_eq!(initial.transitions_total, 0);
        assert_eq!(
            initial.transition_ring_capacity,
            ROLLOUT_TRANSITION_RING_CAPACITY
        );
        assert!(initial.recent_transitions.is_empty());

        report_healthy_host(&fleet.service, "aspen1", commit1, 1, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", commit1, 1, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", commit1, 1, now_ms)?;

        let checkout_dir = tempfile::tempdir()?;
        let git_dir = checkout_dir.path().join(".git");
        std::fs::create_dir_all(git_dir.join("refs/heads"))?;
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

        let _ = route_operator_post(
            &fleet.service,
            "/v1/config/reload",
            &serde_json::json!({
                "autonomous_rollout_enabled": true,
                "autonomous_rollout_checkout": checkout_dir.path().display().to_string(),
                "speculative_admission_mode": "admit_to_fleet_work"
            }),
            now_ms + 100,
        )?;

        // Tick 1: observes commit1, plans & admits 2 tickets.
        let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
        let snap1 = fleet.service.rollout_loop_snapshot();
        assert_eq!(snap1.ticks_total, 1);
        assert_eq!(snap1.last_tick_ms, Some(now_ms + 1_000));
        assert_eq!(snap1.last_observed_head.as_deref(), Some(commit1));
        assert_eq!(snap1.speculative_tickets_planned_total, 2);
        assert_eq!(snap1.speculative_tickets_admitted_total, 2);
        assert_eq!(snap1.speculative_tickets_deduped_total, 0);
        assert_eq!(snap1.dedup_ring_len, 2);
        assert_eq!(snap1.dedup_ring_capacity, 128);

        // Ingest unhealthy watchdog probe + advance checkout to commit2, then tick.
        let _ = fleet.service.record_watchdog_probe(
            kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
                host: "aspen2".to_owned(),
                systemd_units_active: false,
                failed_units: vec!["onix-creds-agent.service".to_owned()],
                creds_agent_healthy: false,
                vault_unsealed: false,
                tailscale_reachable: true,
                generation_digest: Some("sha256:bad".to_owned()),
                expected_generation_digest: Some("sha256:good".to_owned()),
                probe_age_secs: 5,
                max_probe_age_secs: Some(60),
                retry_attempt: 0,
            },
            None,
            now_ms + 1_500,
        );
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
        let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
        let snap2 = fleet.service.rollout_loop_snapshot();
        assert_eq!(snap2.ticks_total, 2);
        assert_eq!(snap2.last_tick_ms, Some(now_ms + 2_000));
        assert_eq!(snap2.last_observed_head.as_deref(), Some(commit2));
        assert_eq!(snap2.speculative_tickets_planned_total, 4);
        assert_eq!(snap2.speculative_tickets_admitted_total, 4);
        assert_eq!(snap2.dedup_ring_len, 4);
        assert_eq!(snap2.watchdog_probes_drained_total, 1);
        assert_eq!(snap2.watchdog_rollbacks_total, 1);
        assert_eq!(snap2.watchdog_advances_total, 0);
        assert_eq!(snap2.last_watchdog_outcome.as_deref(), Some("failed"));

        // Ingest healthy watchdog probe, keep commit2 (dedup 2 tickets), then tick.
        let _ = fleet.service.record_watchdog_probe(
            kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
                host: "aspen2".to_owned(),
                systemd_units_active: true,
                failed_units: Vec::new(),
                creds_agent_healthy: true,
                vault_unsealed: true,
                tailscale_reachable: true,
                generation_digest: Some("sha256:good".to_owned()),
                expected_generation_digest: Some("sha256:good".to_owned()),
                probe_age_secs: 2,
                max_probe_age_secs: Some(60),
                retry_attempt: 0,
            },
            None,
            now_ms + 2_500,
        );
        let _ = fleet.dispatcher.tick(now_ms + 3_000)?;
        let snap3 = fleet.service.rollout_loop_snapshot();
        assert_eq!(snap3.ticks_total, 3);
        assert_eq!(snap3.speculative_tickets_deduped_total, 2);
        assert_eq!(snap3.watchdog_probes_drained_total, 2);
        assert_eq!(snap3.watchdog_rollbacks_total, 1);
        assert_eq!(snap3.watchdog_advances_total, 1);
        assert_eq!(snap3.last_watchdog_outcome.as_deref(), Some("healthy"));
        let kinds: Vec<RolloutTransitionKind> = snap3
            .recent_transitions
            .iter()
            .map(|event| event.kind)
            .collect();
        assert_eq!(
            kinds,
            vec![
                RolloutTransitionKind::PolicyModeSynced,
                RolloutTransitionKind::VcsHeadObserved,
                RolloutTransitionKind::SpeculativeWorkAdmitted,
                RolloutTransitionKind::VcsHeadObserved,
                RolloutTransitionKind::SpeculativeWorkAdmitted,
                RolloutTransitionKind::WatchdogCanaryRolledBack,
                RolloutTransitionKind::WatchdogCanaryAdvanced,
            ]
        );
        assert_eq!(snap3.transitions_total, 7);
        Ok(())
    }

    #[test]
    fn transition_audit_ring_evicts_fifo_at_64_and_suppresses_idle_and_dedup_spam() -> TestResult {
        // 1. FIFO eviction at 64 entries with monotonic 1-based seq (never resets on eviction)
        //    plus UTF-8 byte-length bounds on host/vcs_head/detail.
        let mut state = AutonomousRolloutState::default();
        let long_host = "h".repeat(200);
        let long_head = "a".repeat(200);
        let long_detail = "d".repeat(400);
        for idx in 1..=80_u64 {
            let host = if idx == 80 {
                Some(long_host.as_str())
            } else {
                Some("aspen2")
            };
            let head = if idx == 80 {
                Some(long_head.as_str())
            } else {
                None
            };
            let detail = if idx == 80 {
                long_detail.as_str()
            } else {
                "watchdog canary advance"
            };
            state.record_transition(
                1_780_000_000_000 + idx,
                RolloutTransitionKind::WatchdogCanaryAdvanced,
                host,
                head,
                detail,
            );
        }
        let evicted_snap = state.snapshot();
        assert_eq!(evicted_snap.transitions_total, 80);
        assert_eq!(
            evicted_snap.transition_ring_capacity,
            ROLLOUT_TRANSITION_RING_CAPACITY
        );
        assert_eq!(evicted_snap.recent_transitions.len(), 64);
        assert_eq!(
            evicted_snap.recent_transitions.first().map(|e| e.seq),
            Some(17)
        );
        assert_eq!(
            evicted_snap.recent_transitions.last().map(|e| e.seq),
            Some(80)
        );
        for (offset, event) in evicted_snap.recent_transitions.iter().enumerate() {
            assert_eq!(event.seq, 17 + u64::try_from(offset)?);
        }
        let last_event = evicted_snap
            .recent_transitions
            .last()
            .ok_or("missing last transition")?;
        assert_eq!(
            last_event.host.as_deref().map(str::len),
            Some(crate::gateway::core::MAX_ROLLOUT_TRANSITION_HOST_BYTES)
        );
        assert_eq!(
            last_event.vcs_head.as_deref().map(str::len),
            Some(crate::gateway::core::MAX_ROLLOUT_OBSERVED_HEAD_BYTES)
        );
        assert_eq!(
            last_event.detail.len(),
            crate::gateway::core::MAX_ROLLOUT_TRANSITION_DETAIL_BYTES
        );
        let first_json = serde_json::to_value(
            evicted_snap
                .recent_transitions
                .first()
                .ok_or("missing first transition")?,
        )?;
        assert!(
            first_json.get("vcs_head").is_none(),
            "None vcs_head must be omitted via skip_serializing_if: {first_json}"
        );
        assert_eq!(
            first_json.get("kind"),
            Some(&serde_json::json!("watchdog_canary_advanced"))
        );

        // 2. Real Dispatcher loop: dry-run planning emits PolicyModeSynced -> VcsHeadObserved
        //    -> SpeculativeTicketsPlanned, and 50 subsequent idle/deduped ticks emit ZERO spam!
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_781_000_000_000_u64;
        let commit1 = "4242424242424242424242424242424242424242";
        report_healthy_host(&fleet.service, "aspen1", commit1, 1, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", commit1, 1, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", commit1, 1, now_ms)?;

        let checkout_dir = tempfile::tempdir()?;
        let git_dir = checkout_dir.path().join(".git");
        std::fs::create_dir_all(git_dir.join("refs/heads"))?;
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

        let _ = route_operator_post(
            &fleet.service,
            "/v1/config/reload",
            &serde_json::json!({
                "autonomous_rollout_enabled": true,
                "autonomous_rollout_checkout": checkout_dir.path().display().to_string()
            }),
            now_ms + 100,
        )?;
        let _ = fleet.dispatcher.tick(now_ms + 1_000)?;

        let snap_after_first = fleet.service.rollout_loop_snapshot();
        assert_eq!(snap_after_first.transitions_total, 3);
        let first_kinds: Vec<RolloutTransitionKind> = snap_after_first
            .recent_transitions
            .iter()
            .map(|e| e.kind)
            .collect();
        assert_eq!(
            first_kinds,
            vec![
                RolloutTransitionKind::PolicyModeSynced,
                RolloutTransitionKind::VcsHeadObserved,
                RolloutTransitionKind::SpeculativeTicketsPlanned,
            ]
        );
        assert_eq!(
            snap_after_first
                .recent_transitions
                .get(1)
                .and_then(|e| e.vcs_head.as_deref()),
            Some(commit1)
        );
        assert_eq!(
            snap_after_first
                .recent_transitions
                .get(2)
                .and_then(|e| e.vcs_head.as_deref()),
            Some(commit1)
        );

        // 50 repeated ticks with the same VCS head and no new probes emit ZERO transitions!
        for step in 1..=50_u64 {
            let _ = fleet.dispatcher.tick(now_ms + 1_000 + step * 1_000)?;
        }
        let snap_after_dedup = fleet.service.rollout_loop_snapshot();
        assert_eq!(snap_after_dedup.ticks_total, 51);
        assert_eq!(snap_after_dedup.transitions_total, 3);
        assert_eq!(snap_after_dedup.recent_transitions.len(), 3);

        // Reloading an unrelated policy field (autonomous_reconcile) does NOT emit PolicyModeSynced.
        let _ = route_operator_post(
            &fleet.service,
            "/v1/config/reload",
            &serde_json::json!({
                "autonomous_reconcile": false
            }),
            now_ms + 60_000,
        )?;
        let _ = fleet.dispatcher.tick(now_ms + 61_000)?;
        assert_eq!(fleet.service.rollout_loop_snapshot().transitions_total, 3);

        // Disabling autonomous rollout emits PolicyModeSynced and publishes immediately.
        let _ = route_operator_post(
            &fleet.service,
            "/v1/config/reload",
            &serde_json::json!({
                "autonomous_rollout_enabled": false
            }),
            now_ms + 62_000,
        )?;
        let _ = fleet.dispatcher.tick(now_ms + 63_000)?;
        for step in 1..=20_u64 {
            let _ = fleet.dispatcher.tick(now_ms + 63_000 + step * 1_000)?;
        }
        let snap_disabled = fleet.service.rollout_loop_snapshot();
        assert_eq!(snap_disabled.transitions_total, 4);
        assert_eq!(snap_disabled.recent_transitions.len(), 4);
        assert_eq!(
            snap_disabled.recent_transitions.last().map(|e| e.kind),
            Some(RolloutTransitionKind::PolicyModeSynced)
        );
        Ok(())
    }

    #[test]
    fn rollout_loop_snapshot_with_since_seq_filters_and_detects_eviction_gaps() -> TestResult {
        // Empty ring: None omits metadata, Some(0) reports no gap.
        let empty = super::RolloutLoopSnapshot::default();
        let empty_unfiltered = empty.clone().with_since_seq(None);
        assert_eq!(empty_unfiltered.filtered_since_seq, None);
        assert_eq!(empty_unfiltered.cursor_gap_detected, None);
        let empty_json = serde_json::to_value(&empty_unfiltered)?;
        assert!(empty_json.get("filtered_since_seq").is_none());
        assert!(empty_json.get("cursor_gap_detected").is_none());

        let empty_zero = empty.with_since_seq(Some(0));
        assert_eq!(empty_zero.filtered_since_seq, Some(0));
        assert_eq!(empty_zero.cursor_gap_detected, Some(false));
        assert!(empty_zero.recent_transitions.is_empty());

        // Populate 5 transitions (seq 1..=5, no evictions).
        let mut state = AutonomousRolloutState::default();
        for idx in 1..=5_u64 {
            state.record_transition(
                1_000 + idx,
                RolloutTransitionKind::VcsHeadObserved,
                None,
                Some(&format!("rev-{idx}")),
                &format!("transition {idx}"),
            );
        }
        let snap5 = state.snapshot();
        let since2 = snap5.clone().with_since_seq(Some(2));
        assert_eq!(since2.transitions_total, 5);
        assert_eq!(since2.transition_ring_capacity, 64);
        assert_eq!(since2.filtered_since_seq, Some(2));
        assert_eq!(since2.cursor_gap_detected, Some(false));
        let seqs_since2: Vec<u64> = since2.recent_transitions.iter().map(|e| e.seq).collect();
        assert_eq!(seqs_since2, vec![3, 4, 5]);

        let since5 = snap5.clone().with_since_seq(Some(5));
        assert_eq!(since5.filtered_since_seq, Some(5));
        assert_eq!(since5.cursor_gap_detected, Some(false));
        assert!(since5.recent_transitions.is_empty());

        let since_max = snap5.with_since_seq(Some(u64::MAX));
        assert_eq!(since_max.filtered_since_seq, Some(u64::MAX));
        assert_eq!(since_max.cursor_gap_detected, Some(false));
        assert!(since_max.recent_transitions.is_empty());

        // Populate 75 more transitions -> 80 total, evicting seq 1..=16, retaining 17..=80.
        for idx in 6..=80_u64 {
            state.record_transition(
                1_000 + idx,
                RolloutTransitionKind::WatchdogCanaryAdvanced,
                Some("aspen2"),
                None,
                &format!("transition {idx}"),
            );
        }
        let snap80 = state.snapshot();
        assert_eq!(snap80.transitions_total, 80);
        assert_eq!(snap80.recent_transitions.len(), 64);

        // Cursor 5 < oldest (17) - 1 -> gap detected, returns retained 17..=80.
        let gapped = snap80.clone().with_since_seq(Some(5));
        assert_eq!(gapped.filtered_since_seq, Some(5));
        assert_eq!(gapped.cursor_gap_detected, Some(true));
        let gapped_seqs: Vec<u64> = gapped.recent_transitions.iter().map(|e| e.seq).collect();
        assert_eq!(gapped_seqs, (17..=80_u64).collect::<Vec<_>>());

        // Cursor 15 -> seq 16 was evicted -> gap detected.
        let gap_edge = snap80.clone().with_since_seq(Some(15));
        assert_eq!(gap_edge.cursor_gap_detected, Some(true));

        // Cursor 16 -> contiguous with oldest retained seq 17 -> NO gap!
        let contiguous = snap80.clone().with_since_seq(Some(16));
        assert_eq!(contiguous.cursor_gap_detected, Some(false));
        assert_eq!(contiguous.recent_transitions.len(), 64);

        // Cursor 78 -> NO gap, returns only 79, 80.
        let tail = snap80.with_since_seq(Some(78));
        assert_eq!(tail.cursor_gap_detected, Some(false));
        let tail_seqs: Vec<u64> = tail.recent_transitions.iter().map(|e| e.seq).collect();
        assert_eq!(tail_seqs, vec![79, 80]);
        Ok(())
    }

    #[test]
    fn multi_host_arch_tickets_cover_every_target_host_and_support_per_host_projection()
    -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_782_000_000_000_u64;
        report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
        report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
        report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

        let rev = "rev-k3c2-multi-host-001";
        let report = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                target_rev: Some(rev.to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 1_000,
        )?;
        let x86_ticket = report
            .speculative_work_tickets
            .iter()
            .find(|t| t.arch == kiln_fleet_core::speculative_build::TargetArch::X86_64Linux)
            .ok_or("expected x86_64-linux ticket")?;
        // Every x86_64 target host MUST appear in target_attrs (not only primary_host!).
        assert_eq!(
            x86_ticket.target_hosts,
            vec![
                "aspen1".to_owned(),
                "aspen2".to_owned(),
                "britton-desktop".to_owned(),
            ]
        );
        assert_eq!(
            x86_ticket.target_attrs,
            vec![
                ".#nixosConfigurations.aspen1.config.system.build.toplevel".to_owned(),
                ".#nixosConfigurations.aspen2.config.system.build.toplevel".to_owned(),
                ".#nixosConfigurations.britton-desktop.config.system.build.toplevel".to_owned(),
            ]
        );
        // Per-host projection emits a distinct ticket for EVERY scheduled host across arches.
        let plan = report
            .speculative_plan
            .as_ref()
            .ok_or("expected speculative plan")?;
        let bridge = SpeculativeWorkAdmissionBridge::new(SpeculativeAdmissionMode::DryRunPlanOnly);
        let per_host = bridge.plan_per_host_tickets(plan);
        assert_eq!(per_host.len(), 4);
        let host_attrs: std::collections::BTreeSet<&str> =
            per_host.iter().map(|t| t.target_attr.as_str()).collect();
        for host in ["aspen1", "aspen2", "britton-desktop", "britton-mac-pro"] {
            let expected = format!(".#nixosConfigurations.{host}.config.system.build.toplevel");
            assert!(
                host_attrs.contains(expected.as_str()),
                "missing per-host ticket for {host}: {host_attrs:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn transient_admission_failure_does_not_wedge_last_speculative_rev_and_retries() -> TestResult {
        let mut fleet = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_783_000_000_000_u64;
        report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
        report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;
        fleet
            .dispatcher
            .set_speculative_admission_mode(SpeculativeAdmissionMode::AdmitToFleetWork);

        // Simulate transient admission failure (unenrolled repo -> /v1/work/admit fails).
        let failed_rev = "rev-k3c2-transient-fail";
        let failed_report = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                repo: Some("unenrolled/transient-repo".to_owned()),
                target_rev: Some(failed_rev.to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 1_000,
        )?;
        assert!(
            failed_report
                .speculative_work_tickets
                .iter()
                .all(|t| t.admission_error.is_some())
        );
        // CRITICAL: last_speculative_rev MUST NOT advance when admission failed!
        assert_eq!(fleet.dispatcher.last_speculative_rev(), None);

        // Next tick on the SAME revision with an enrolled repo MUST retry (not skip as duplicate!)
        // and advance last_speculative_rev once admission succeeds.
        let retry_report = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                repo: Some("onixcomputer/onix-core".to_owned()),
                target_rev: Some(failed_rev.to_owned()),
                ..RolloutTickInput::default()
            },
            now_ms + 2_000,
        )?;
        assert!(!retry_report.speculative_skipped_duplicate);
        assert!(
            retry_report
                .speculative_work_tickets
                .iter()
                .all(|t| t.admitted && t.admission_error.is_none())
        );
        assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(failed_rev));
        Ok(())
    }

    #[test]
    fn autonomous_rollout_step_executes_watchdog_auto_rollback_and_advance_next_wave() -> TestResult
    {
        // 1. AutoRollback transitions active canary rollout to AbortedAndRolledBack
        //    and pauses the failing host under autonomous_reconcile.
        let mut fleet_rb = spawn_multi_arch_dispatcher()?;
        let now_ms = 1_784_000_000_000_u64;
        fleet_rb
            .dispatcher
            .attach_active_canary_rollout(three_wave_plan(700), 700)?;
        let _ = route_operator_post(
            &fleet_rb.service,
            "/v1/config/reload",
            &serde_json::json!({
                "autonomous_reconcile": true,
                "autonomous_rollout_enabled": true
            }),
            now_ms,
        )?;
        let _ = fleet_rb.service.record_watchdog_probe(
            kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
                host: "aspen2".to_owned(),
                systemd_units_active: false,
                failed_units: vec!["onix-creds-agent.service".to_owned()],
                creds_agent_healthy: false,
                vault_unsealed: false,
                tailscale_reachable: true,
                generation_digest: Some("sha256:bad".to_owned()),
                expected_generation_digest: Some("sha256:good".to_owned()),
                probe_age_secs: 2,
                max_probe_age_secs: Some(60),
                retry_attempt: 0,
            },
            None,
            now_ms + 500,
        );
        let _ = fleet_rb.dispatcher.tick(now_ms + 1_000)?;
        let rb_state = fleet_rb.dispatcher.rollout_state();
        assert_eq!(rb_state.watchdog_auto_rollbacks_executed_total, 1);
        assert!(rb_state.watchdog_paused_hosts.contains("aspen2"));
        let active_rb = rb_state
            .active_canary_rollout
            .as_ref()
            .ok_or("expected active canary rollout")?;
        assert!(
            matches!(
                &active_rb.machine.state,
                kiln_fleet_core::canary_rollout::RolloutState::AbortedAndRolledBack {
                    failed_host,
                    ..
                } if failed_host == "aspen2"
            ),
            "expected AbortedAndRolledBack for aspen2, got {:?}",
            active_rb.machine.state
        );
        assert!(
            rb_state
                .recent_executed_watchdog_actions
                .back()
                .is_some_and(|exec| exec.host == "aspen2" && exec.host_paused)
        );

        // 2. AdvanceNextWave steps the active canary rollout from wave 0 -> wave 1 (aspen1).
        let mut fleet_adv = spawn_multi_arch_dispatcher()?;
        fleet_adv
            .dispatcher
            .attach_active_canary_rollout(three_wave_plan(701), 701)?;
        fleet_adv.dispatcher.set_autonomous_rollout_enabled(true);
        let _ = fleet_adv.service.record_watchdog_probe(
            kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
                host: "aspen2".to_owned(),
                systemd_units_active: true,
                failed_units: Vec::new(),
                creds_agent_healthy: true,
                vault_unsealed: true,
                tailscale_reachable: true,
                generation_digest: Some("sha256:good".to_owned()),
                expected_generation_digest: Some("sha256:good".to_owned()),
                probe_age_secs: 2,
                max_probe_age_secs: Some(60),
                retry_attempt: 0,
            },
            None,
            now_ms + 500,
        );
        let _ = fleet_adv.dispatcher.tick(now_ms + 1_000)?;
        let adv_state = fleet_adv.dispatcher.rollout_state();
        assert_eq!(adv_state.watchdog_wave_advances_executed_total, 1);
        let active_adv = adv_state
            .active_canary_rollout
            .as_ref()
            .ok_or("expected active canary rollout")?;
        assert!(
            matches!(
                &active_adv.machine.state,
                kiln_fleet_core::canary_rollout::RolloutState::DeployingWave { wave_idx: 1 }
            ),
            "expected wave 0 -> wave 1 advance, got {:?}",
            active_adv.machine.state
        );
        assert!(active_adv.emitted_commands.iter().any(|cmd| matches!(
            cmd,
            kiln_fleet_core::canary_rollout::RolloutCommand::DeployHost { wave_idx: 1, host, .. }
                if host == "aspen1"
        )));
        Ok(())
    }
}
