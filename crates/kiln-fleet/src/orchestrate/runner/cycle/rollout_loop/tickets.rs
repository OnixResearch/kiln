//! Pure speculative build work-ticket projection and bounded Fleet admission bridge.

use super::{AutonomousRolloutState, RolloutTransitionKind, SpeculativeAdmissionMode};

/// Hard bound on retained recent speculative work-admission tickets and
/// per-`(repo, commit_sha, arch)` deduplication ring keys.
pub const MAX_ADMITTED_SPECULATIVE_TICKETS: usize = 128;

/// Default Fleet work priority (`1..=255`) for admitted speculative build tickets.
const DEFAULT_SPECULATIVE_WORK_PRIORITY: u8 =
    kiln_fleet_core::wire_types::DEFAULT_OPERATOR_WORK_PRIORITY;

/// Bounded attempt budget (`1..=10`) for admitted speculative build tickets.
const DEFAULT_SPECULATIVE_WORK_BUDGET_ATTEMPTS: u32 = 1;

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
