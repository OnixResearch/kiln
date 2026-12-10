//! Machine drift reporting, spec/status mutations, pause/resume, and taints endpoints.

use std::borrow::ToOwned;

/// Canonical NixOS active system profile symlink path.
const NIXOS_SYSTEM_PROFILE_PATH: &str = "/nix/var/nix/profiles/system";

/// Half of [`kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS`] (60s):
/// semantically unchanged machine status heartbeats fresher than this window
/// short-circuit before Raft consensus, while older heartbeats replicate to
/// keep `reported_ms` fresh well before the 120s staleness cutoff.
const STATUS_HEARTBEAT_REFRESH_WINDOW_MS: u64 =
    kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS / 2;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SpecBody {
    target_rev: String,
    target_flake_ref: String,
    #[serde(default = "crate::runtime::default_none")]
    expected_generation: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    expected_resource_version: Option<u64>,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct StatusBody {
    #[serde(default = "crate::runtime::default_none")]
    observed_rev: Option<String>,
    #[serde(default = "crate::runtime::default_zero_u64")]
    observed_generation: u64,
    #[serde(default = "crate::runtime::default_none")]
    system_path: Option<String>,
    #[serde(default = "crate::runtime::default_empty_vec")]
    conditions: Vec<kiln_fleet_core::drift::MachineCondition>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PauseBody {
    reason: String,
    #[serde(default = "crate::runtime::default_none")]
    drain_timeout_ms: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    expected_resource_version: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeBody {
    #[serde(default = "crate::runtime::default_none")]
    expected_resource_version: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TaintsBody {
    taints: Vec<kiln_fleet_core::scheduling::MachineTaint>,
    #[serde(default = "crate::runtime::default_none")]
    expected_resource_version: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ForgetBody {}

impl crate::gateway::core::Service {
    /// Classify machine drift cleanly, eliminating false `drifted` noise from
    /// legacy/unset `observed_generation == 0` heartbeats when `observed_rev`
    /// already matches `spec.target_rev` and the host is fresh, ready, and
    /// non-degraded.
    #[must_use]
    pub(in crate::gateway) fn classify_machine_drift_effective(
        spec: Option<&kiln_fleet_core::drift::MachineSpec>,
        status: Option<&kiln_fleet_core::drift::MachineObservedStatus>,
        stale_after_ms: u64,
        now_ms: u64,
    ) -> kiln_fleet_core::drift::MachineDriftState {
        classify_effective_machine_drift(spec, status, stale_after_ms, now_ms)
    }

    // r[impl kiln.fleet.machine_drift.classify]
    pub(in crate::gateway) fn machines_drift(&self, now_ms: u64) -> crate::gateway::core::Handled {
        let names: Vec<String> = self
            .config
            .machines()
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        let mut pool = self.open("GET /v1/machines/drift")?;
        let mut reports = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_machine_drift(
                &names,
                kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        for report in reports.values_mut() {
            report.drift = Self::classify_machine_drift_effective(
                report.spec.as_ref(),
                report.status.as_ref(),
                kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms,
            );
        }
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "observed_ms": now_ms, "machines": reports }),
        ))
    }

    // r[impl kiln.fleet.machine_drift.cas]
    // r[impl kiln.fleet.machine_drift.cas.conflict]
    pub(in crate::gateway) fn set_machine_spec(
        &self,
        machine: &str,
        name: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        validate_machine_name(name)?;
        let body: SpecBody = crate::gateway::core::diag::parse_body(body)?;
        let req = kiln_fleet_core::drift::SpecUpdateRequest {
            machine: name.to_owned(),
            target_rev: body.target_rev,
            target_flake_ref: body.target_flake_ref,
            expected_generation: body.expected_generation,
        };
        let mut pool = self.open("POST /v1/machines/{name}/spec")?;
        let (spec, rv) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_set_machine_spec(
                &req,
                body.expected_resource_version,
                machine,
                self.is_effective_operator(machine),
                now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "spec": spec, "rv": rv }),
        ))
    }

    /// Leader-side read-only preparation for clustered `POST /v1/machines/{name}/status`.
    ///
    /// Validates authorization and payload, resolves `observed_generation == 0`
    /// deterministically once on the leader (from `system_path`, local NixOS
    /// profile symlink when `name == self.config.machine`, or matched-rev spec
    /// generation), and short-circuits semantically identical fresh heartbeats
    /// with HTTP 200 (0 Raft commits).
    pub(in crate::gateway) fn prepare_replicated_machine_status(
        &self,
        machine: &str,
        name: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Result<std::ops::ControlFlow<crate::http::Response, Vec<u8>>, crate::gateway::core::ReplyErr>
    {
        if machine != name && !self.is_effective_operator(machine) {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_operator_required",
                "only the host itself or an operator may report machine status",
            ));
        }
        validate_machine_name(name)?;
        let mut parsed: StatusBody = crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("GET /v1/machines/drift")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let fleet_state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let spec = fleet_state.machine_specs.get(name);
        let existing = fleet_state.machine_statuses.get(name);

        let allow_local_profile = name == self.config.machine;
        resolve_status_body_generation(&mut parsed, spec, allow_local_profile);

        let incoming = kiln_fleet_core::drift::MachineObservedStatus {
            machine: name.to_owned(),
            observed_rev: parsed.observed_rev.clone(),
            observed_generation: parsed.observed_generation,
            system_path: parsed.system_path.clone(),
            conditions: parsed.conditions.clone(),
            reported_ms: now_ms,
        };
        if let Some(current) = existing
            && is_machine_status_unchanged_and_fresh(current, &incoming, now_ms)
        {
            let rv = implementer
                .fleet_head_rv()
                .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
            let drift = Self::classify_machine_drift_effective(
                spec,
                Some(current),
                kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms,
            );
            let report = kiln_implementer::MachineDriftReport {
                machine: name.to_owned(),
                spec: spec.cloned(),
                status: Some(current.clone()),
                drift,
            };
            let mut payload = build_machine_status_payload(&report, rv, now_ms);
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("deduplicated".to_owned(), serde_json::json!(true));
            }
            return Ok(std::ops::ControlFlow::Break(crate::http::Response::new(
                200, payload,
            )));
        }

        let encoded = serde_json::to_vec(&parsed).map_err(|err| {
            crate::gateway::core::err_reply(
                500,
                "fleet_status_encode",
                format!("cannot encode machine status payload: {err}"),
            )
        })?;
        Ok(std::ops::ControlFlow::Continue(encoded))
    }

    pub(in crate::gateway) fn report_machine_status(
        &self,
        machine: &str,
        name: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        if machine != name && !self.is_effective_operator(machine) {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_operator_required",
                "only the host itself or an operator may report machine status",
            ));
        }
        validate_machine_name(name)?;
        let mut body: StatusBody = crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/machines/{name}/status")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        if body.observed_generation == 0 {
            let fleet_state = implementer
                .fleet_state()
                .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
            let spec = fleet_state.machine_specs.get(name);
            // Probe local `/nix/var/nix/profiles/system` only in single-node mode.
            // In cluster mode `prepare_replicated_machine_status` already resolved it
            // once on the leader before Raft commit so replica apply is deterministic.
            let allow_local_profile = self.cluster().is_none() && name == self.config.machine;
            resolve_status_body_generation(&mut body, spec, allow_local_profile);
        }
        let status = kiln_fleet_core::drift::MachineObservedStatus {
            machine: name.to_owned(),
            observed_rev: body.observed_rev,
            observed_generation: body.observed_generation,
            system_path: body.system_path,
            conditions: body.conditions,
            reported_ms: now_ms,
        };
        let (mut report, rv) = implementer
            .fleet_report_machine_status(status, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        report.drift = Self::classify_machine_drift_effective(
            report.spec.as_ref(),
            report.status.as_ref(),
            kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS,
            now_ms,
        );
        let payload = build_machine_status_payload(&report, rv, now_ms);
        Ok(crate::http::Response::new(200, payload))
    }

    // r[impl kiln.fleet.pause.no_schedule]
    // r[impl kiln.fleet.fdb.admit]
    pub(in crate::gateway) fn pause_machine(
        &self,
        machine: &str,
        name: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        validate_machine_name(name)?;
        let body: PauseBody = crate::gateway::core::diag::parse_body(body)?;
        let reason = crate::controls::validate_reason(Some(&body.reason))
            .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_body", msg))?
            .ok_or_else(|| {
                crate::gateway::core::err_reply(400, "fleet_body", "pause reason is required")
            })?;
        let deadline = now_ms.saturating_add(
            body.drain_timeout_ms
                .unwrap_or(kiln_fleet_core::scheduling::DEFAULT_DRAIN_TIMEOUT_MS),
        );
        let mut pool = self.open("POST /v1/machines/{name}/pause")?;
        let (pause, rv) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_pause_machine(
                name,
                reason,
                deadline,
                body.expected_resource_version,
                machine,
                true,
                now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "machine": name, "pause": pause, "rv": rv }),
        ))
    }

    pub(in crate::gateway) fn resume_machine(
        &self,
        machine: &str,
        name: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        validate_machine_name(name)?;
        let body: ResumeBody = if body.is_empty() {
            ResumeBody {
                expected_resource_version: None,
            }
        } else {
            crate::gateway::core::diag::parse_body(body)?
        };
        let mut pool = self.open("POST /v1/machines/{name}/resume")?;
        let (pause, rv) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_resume_machine(name, body.expected_resource_version, machine, true, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "machine": name, "pause": pause, "rv": rv }),
        ))
    }

    pub(in crate::gateway) fn set_machine_taints(
        &self,
        machine: &str,
        name: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        validate_machine_name(name)?;
        let body: TaintsBody = crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/machines/{name}/taints")?;
        let (taints, rv) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_set_machine_taints(
                name,
                body.taints,
                body.expected_resource_version,
                machine,
                true,
                now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "machine": name, "taints": taints, "rv": rv }),
        ))
    }

    pub(in crate::gateway) fn forget_machine(
        &self,
        machine: &str,
        name: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        validate_machine_name(name)?;
        if !body.is_empty() {
            let _body: ForgetBody = crate::gateway::core::diag::parse_body(body)?;
        }
        let mut pool = self.open("POST /v1/machines/{name}/forget")?;
        let (outcome, rv) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_forget_machine(name, self.is_effective_operator(machine), now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "machine": outcome.machine,
                "forgotten": outcome.removed_spec
                    || outcome.removed_status
                    || outcome.removed_pause
                    || outcome.removed_taints,
                "removed_spec": outcome.removed_spec,
                "removed_status": outcome.removed_status,
                "removed_pause": outcome.removed_pause,
                "removed_taints": outcome.removed_taints,
                "rv": rv,
            }),
        ))
    }
}

fn validate_machine_name(name: &str) -> Result<(), crate::gateway::core::ReplyErr> {
    if !crate::config::machine_label(name) {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_machine_invalid",
            "machine name must be a lowercase label",
        ));
    }
    Ok(())
}

fn build_machine_status_payload(
    report: &kiln_implementer::MachineDriftReport,
    rv: u64,
    now_ms: u64,
) -> serde_json::Value {
    let mut payload = serde_json::json!({ "report": report, "rv": rv });
    if let Some(observed) = report.status.as_ref()
        && let Some(remediation) = crate::gateway::coord::plan_deploy_guard_remediation(
            &report.machine,
            observed,
            report.spec.as_ref().map(|spec| spec.target_rev.as_str()),
            now_ms,
        )
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("remediation".to_owned(), remediation);
    }
    payload
}

/// Parse a NixOS generation number from a profile symlink target or path
/// matching `system-<N>-link` (e.g. `system-338-link` or
/// `/nix/var/nix/profiles/system-1043-link`). Returns `None` for non-matching
/// names, zero, non-digit tokens, or integer overflow.
#[must_use]
fn parse_nixos_generation_target(target: &std::path::Path) -> Option<u64> {
    let file_name = target.file_name()?.to_str()?;
    let digits = file_name.strip_prefix("system-")?.strip_suffix("-link")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let generation = digits.parse::<u64>().ok()?;
    (generation > 0).then_some(generation)
}

/// Read the active NixOS system generation from `profile_path` (typically
/// `/nix/var/nix/profiles/system`) using `std::fs::read_link` (zero POSIX/shell).
#[must_use]
fn read_nixos_system_generation(profile_path: &std::path::Path) -> Option<u64> {
    let target = std::fs::read_link(profile_path).ok()?;
    parse_nixos_generation_target(&target)
}

fn is_machine_ready(conditions: &[kiln_fleet_core::drift::MachineCondition]) -> bool {
    conditions.iter().any(|condition| {
        condition.kind == kiln_fleet_core::drift::MachineConditionKind::Ready
            && condition.status == kiln_fleet_core::drift::ConditionStatus::True
    })
}

fn is_machine_degraded(conditions: &[kiln_fleet_core::drift::MachineCondition]) -> bool {
    conditions.iter().any(|condition| {
        (condition.kind == kiln_fleet_core::drift::MachineConditionKind::Degraded
            && condition.status == kiln_fleet_core::drift::ConditionStatus::True)
            || (condition.kind == kiln_fleet_core::drift::MachineConditionKind::SmokePassed
                && condition.status == kiln_fleet_core::drift::ConditionStatus::False)
    })
}

fn resolve_status_body_generation(
    body: &mut StatusBody,
    spec: Option<&kiln_fleet_core::drift::MachineSpec>,
    allow_local_profile: bool,
) {
    resolve_status_body_generation_with_profile_path(
        body,
        spec,
        allow_local_profile.then(|| std::path::Path::new(NIXOS_SYSTEM_PROFILE_PATH)),
    );
}

fn resolve_status_body_generation_with_profile_path(
    body: &mut StatusBody,
    spec: Option<&kiln_fleet_core::drift::MachineSpec>,
    local_profile_path: Option<&std::path::Path>,
) {
    if body.observed_generation > 0 {
        return;
    }
    let nixos_gen = body
        .system_path
        .as_deref()
        .and_then(|path| parse_nixos_generation_target(std::path::Path::new(path)))
        .or_else(|| local_profile_path.and_then(read_nixos_system_generation));
    let spec_aligned_gen = spec.and_then(|spec| {
        let rev_matches = body.observed_rev.as_deref() == Some(spec.target_rev.as_str());
        let ready = is_machine_ready(&body.conditions);
        let degraded = is_machine_degraded(&body.conditions);
        (rev_matches && ready && !degraded).then_some(spec.spec_generation)
    });
    let resolved = match (nixos_gen, spec_aligned_gen) {
        (Some(nix_gen), Some(spec_gen)) => nix_gen.max(spec_gen),
        (Some(nix_gen), None) => nix_gen,
        (None, Some(spec_gen)) => spec_gen,
        (None, None) => 0,
    };
    if resolved > 0 {
        body.observed_generation = resolved;
        for condition in &mut body.conditions {
            if condition.observed_generation == 0 {
                condition.observed_generation = resolved;
            }
        }
    }
}

#[must_use]
fn classify_effective_machine_drift(
    spec: Option<&kiln_fleet_core::drift::MachineSpec>,
    status: Option<&kiln_fleet_core::drift::MachineObservedStatus>,
    stale_after_ms: u64,
    now_ms: u64,
) -> kiln_fleet_core::drift::MachineDriftState {
    let raw = kiln_fleet_core::drift::classify_machine_drift(spec, status, stale_after_ms, now_ms);
    if let kiln_fleet_core::drift::MachineDriftState::Drifted {
        observed_generation: 0,
        ..
    } = &raw
        && let (Some(spec), Some(status)) = (spec, status)
        && status.observed_rev.as_deref() == Some(spec.target_rev.as_str())
        && is_machine_ready(&status.conditions)
    {
        return kiln_fleet_core::drift::MachineDriftState::InSync {
            rev: spec.target_rev.clone(),
            generation: spec.spec_generation,
        };
    }
    raw
}

fn condition_semantically_eq(
    left: &kiln_fleet_core::drift::MachineCondition,
    right: &kiln_fleet_core::drift::MachineCondition,
) -> bool {
    left.kind == right.kind
        && left.status == right.status
        && left.observed_generation == right.observed_generation
        && left.reason == right.reason
}

fn conditions_semantically_eq(
    left: &[kiln_fleet_core::drift::MachineCondition],
    right: &[kiln_fleet_core::drift::MachineCondition],
) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right.iter())
            .all(|(a, b)| condition_semantically_eq(a, b))
}

/// Returns `true` iff `incoming` is semantically identical to `existing`
/// (`observed_rev`, `observed_generation`, `system_path`, and condition
/// kind/status/generation/reason) AND `existing.reported_ms` is still within
/// [`STATUS_HEARTBEAT_REFRESH_WINDOW_MS`] of `now_ms`.
#[must_use]
fn is_machine_status_unchanged_and_fresh(
    existing: &kiln_fleet_core::drift::MachineObservedStatus,
    incoming: &kiln_fleet_core::drift::MachineObservedStatus,
    now_ms: u64,
) -> bool {
    if existing.observed_rev != incoming.observed_rev
        || existing.observed_generation != incoming.observed_generation
        || existing.system_path != incoming.system_path
        || !conditions_semantically_eq(&existing.conditions, &incoming.conditions)
    {
        return false;
    }
    now_ms.saturating_sub(existing.reported_ms) < STATUS_HEARTBEAT_REFRESH_WINDOW_MS
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_fleet_core::drift::{
        ConditionStatus, DEFAULT_STATUS_STALE_AFTER_MS, MachineCondition, MachineConditionKind,
        MachineDriftState, MachineObservedStatus, MachineSpec,
    };

    fn ready_cond(generation: u64, updated_ms: u64) -> MachineCondition {
        MachineCondition {
            kind: MachineConditionKind::Ready,
            status: ConditionStatus::True,
            observed_generation: generation,
            reason: "nixos active".to_owned(),
            updated_ms,
        }
    }

    fn sample_spec(rev: &str, spec_generation: u64) -> MachineSpec {
        MachineSpec {
            machine: "aspen1".to_owned(),
            target_rev: rev.to_owned(),
            target_flake_ref: format!("github:onixcomputer/onix-core/{rev}"),
            spec_generation,
            updated_ms: 1_000,
        }
    }

    #[test]
    fn parse_nixos_generation_target_accepts_valid_and_rejects_invalid() {
        assert_eq!(
            parse_nixos_generation_target(std::path::Path::new("system-338-link")),
            Some(338)
        );
        assert_eq!(
            parse_nixos_generation_target(std::path::Path::new(
                "/nix/var/nix/profiles/system-1043-link"
            )),
            Some(1043)
        );
        // Negative cases: zero, non-digits, missing prefix/suffix, store path, empty.
        assert_eq!(
            parse_nixos_generation_target(std::path::Path::new("system-0-link")),
            None
        );
        assert_eq!(
            parse_nixos_generation_target(std::path::Path::new("system--link")),
            None
        );
        assert_eq!(
            parse_nixos_generation_target(std::path::Path::new("system-abc-link")),
            None
        );
        assert_eq!(
            parse_nixos_generation_target(std::path::Path::new("system-+338-link")),
            None
        );
        assert_eq!(
            parse_nixos_generation_target(std::path::Path::new("system-338")),
            None
        );
        assert_eq!(
            parse_nixos_generation_target(std::path::Path::new("profile-338-link")),
            None
        );
        assert_eq!(
            parse_nixos_generation_target(std::path::Path::new(
                "/nix/store/abc123-nixos-system-aspen1"
            )),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_nixos_system_generation_reads_real_symlink_and_rejects_bad_paths() -> Result<(), String>
    {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let profile = dir.path().join("system");
        std::os::unix::fs::symlink("system-338-link", &profile).map_err(|err| err.to_string())?;
        assert_eq!(read_nixos_system_generation(&profile), Some(338));

        // Non-matching symlink target returns None.
        let bad_link = dir.path().join("bad-system");
        std::os::unix::fs::symlink("/nix/store/abc-nixos-system", &bad_link)
            .map_err(|err| err.to_string())?;
        assert_eq!(read_nixos_system_generation(&bad_link), None);

        // Regular file (not a symlink) returns None.
        let regular = dir.path().join("regular");
        std::fs::write(&regular, b"system-338-link").map_err(|err| err.to_string())?;
        assert_eq!(read_nixos_system_generation(&regular), None);

        // Missing path returns None.
        assert_eq!(
            read_nixos_system_generation(&dir.path().join("missing")),
            None
        );
        Ok(())
    }

    #[test]
    fn resolve_status_body_generation_handles_profile_spec_and_explicit_cases() -> Result<(), String>
    {
        let spec = sample_spec("rev-338", 338);

        // 1. Explicit non-zero lagging generation is NEVER overwritten.
        let mut explicit_lag = StatusBody {
            observed_rev: Some("rev-338".to_owned()),
            observed_generation: 337,
            system_path: Some("/nix/var/nix/profiles/system-338-link".to_owned()),
            conditions: vec![ready_cond(337, 2_000)],
        };
        resolve_status_body_generation_with_profile_path(&mut explicit_lag, Some(&spec), None);
        assert_eq!(explicit_lag.observed_generation, 337);

        // 2. Unset 0 with system-NNN-link parses real generation even when rev drifts.
        let mut from_system_path = StatusBody {
            observed_rev: Some("rev-old".to_owned()),
            observed_generation: 0,
            system_path: Some("/nix/var/nix/profiles/system-330-link".to_owned()),
            conditions: vec![ready_cond(0, 2_000)],
        };
        resolve_status_body_generation_with_profile_path(&mut from_system_path, Some(&spec), None);
        assert_eq!(from_system_path.observed_generation, 330);
        assert_eq!(
            from_system_path
                .conditions
                .first()
                .map(|c| c.observed_generation),
            Some(330)
        );

        // 3. Remote host with unset 0 + matching rev + ready aligns to spec_generation.
        let mut remote_synced = StatusBody {
            observed_rev: Some("rev-338".to_owned()),
            observed_generation: 0,
            system_path: Some("/nix/store/abc-nixos-system".to_owned()),
            conditions: vec![ready_cond(0, 2_000)],
        };
        resolve_status_body_generation_with_profile_path(&mut remote_synced, Some(&spec), None);
        assert_eq!(remote_synced.observed_generation, 338);

        // 4. Remote host with unset 0 + mismatched rev stays 0 (drifted).
        let mut remote_drifted = StatusBody {
            observed_rev: Some("rev-old".to_owned()),
            observed_generation: 0,
            system_path: Some("/nix/store/old-nixos-system".to_owned()),
            conditions: vec![ready_cond(0, 2_000)],
        };
        resolve_status_body_generation_with_profile_path(&mut remote_drifted, Some(&spec), None);
        assert_eq!(remote_drifted.observed_generation, 0);

        // 5. Local profile symlink provides real generation on the local host.
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
            let profile = dir.path().join("system");
            std::os::unix::fs::symlink("system-1043-link", &profile)
                .map_err(|err| err.to_string())?;
            let mut local_host = StatusBody {
                observed_rev: Some("rev-338".to_owned()),
                observed_generation: 0,
                system_path: Some("/nix/store/abc-nixos-system".to_owned()),
                conditions: vec![ready_cond(0, 2_000)],
            };
            resolve_status_body_generation_with_profile_path(
                &mut local_host,
                Some(&spec),
                Some(&profile),
            );
            assert_eq!(local_host.observed_generation, 1043);
        }
        Ok(())
    }

    #[test]
    fn classify_effective_machine_drift_eliminates_zero_generation_noise_only_when_synced() {
        let now_ms = 50_000;
        let spec = sample_spec("rev-338", 338);

        // Positive: legacy observed_generation: 0 with matching rev + Ready=True -> InSync.
        let synced_zero = MachineObservedStatus {
            machine: "aspen1".to_owned(),
            observed_rev: Some("rev-338".to_owned()),
            observed_generation: 0,
            system_path: Some("/nix/store/abc".to_owned()),
            conditions: vec![ready_cond(0, now_ms)],
            reported_ms: now_ms,
        };
        assert_eq!(
            classify_effective_machine_drift(
                Some(&spec),
                Some(&synced_zero),
                DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms
            ),
            MachineDriftState::InSync {
                rev: "rev-338".to_owned(),
                generation: 338,
            }
        );

        // Negative 1: mismatched rev with observed_generation: 0 -> STILL Drifted.
        let wrong_rev = MachineObservedStatus {
            observed_rev: Some("rev-337".to_owned()),
            ..synced_zero.clone()
        };
        assert!(matches!(
            classify_effective_machine_drift(
                Some(&spec),
                Some(&wrong_rev),
                DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms
            ),
            MachineDriftState::Drifted { .. }
        ));

        // Negative 2: explicit non-zero lagging generation (337 < 338) -> STILL Drifted.
        let explicit_lag = MachineObservedStatus {
            observed_generation: 337,
            ..synced_zero.clone()
        };
        assert!(matches!(
            classify_effective_machine_drift(
                Some(&spec),
                Some(&explicit_lag),
                DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms
            ),
            MachineDriftState::Drifted {
                expected_generation: 338,
                observed_generation: 337,
                ..
            }
        ));

        // Negative 3: missing Ready condition with observed_generation: 0 -> STILL Drifted.
        let not_ready = MachineObservedStatus {
            conditions: Vec::new(),
            ..synced_zero.clone()
        };
        assert!(matches!(
            classify_effective_machine_drift(
                Some(&spec),
                Some(&not_ready),
                DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms
            ),
            MachineDriftState::Drifted { .. }
        ));

        // Negative 4: degraded condition -> STILL Degraded.
        let degraded = MachineObservedStatus {
            conditions: vec![
                ready_cond(0, now_ms),
                MachineCondition {
                    kind: MachineConditionKind::Degraded,
                    status: ConditionStatus::True,
                    observed_generation: 0,
                    reason: "unit failed".to_owned(),
                    updated_ms: now_ms,
                },
            ],
            ..synced_zero.clone()
        };
        assert!(matches!(
            classify_effective_machine_drift(
                Some(&spec),
                Some(&degraded),
                DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms
            ),
            MachineDriftState::Degraded { .. }
        ));

        // Negative 5: stale heartbeat -> STILL Unknown.
        assert!(matches!(
            classify_effective_machine_drift(
                Some(&spec),
                Some(&synced_zero),
                DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms + DEFAULT_STATUS_STALE_AFTER_MS + 1
            ),
            MachineDriftState::Unknown { .. }
        ));
    }

    #[test]
    fn machine_status_dedup_short_circuits_fresh_unchanged_and_replicates_changes_or_refresh() {
        let base_ms = 1_700_000_000_000_u64;
        let existing = MachineObservedStatus {
            machine: "aspen1".to_owned(),
            observed_rev: Some("rev-1".to_owned()),
            observed_generation: 338,
            system_path: Some("/nix/store/sys-1".to_owned()),
            conditions: vec![ready_cond(338, base_ms)],
            reported_ms: base_ms,
        };

        // Identical heartbeat with bumped condition updated_ms within refresh window -> dedup!
        let fresh_same = MachineObservedStatus {
            conditions: vec![ready_cond(338, base_ms + 15_000)],
            reported_ms: base_ms + 15_000,
            ..existing.clone()
        };
        assert!(is_machine_status_unchanged_and_fresh(
            &existing,
            &fresh_same,
            base_ms + 15_000
        ));
        assert!(is_machine_status_unchanged_and_fresh(
            &existing,
            &fresh_same,
            base_ms + STATUS_HEARTBEAT_REFRESH_WINDOW_MS - 1
        ));

        // At or beyond stale refresh window (half of DEFAULT_STATUS_STALE_AFTER_MS) -> replicate!
        assert!(!is_machine_status_unchanged_and_fresh(
            &existing,
            &fresh_same,
            base_ms + STATUS_HEARTBEAT_REFRESH_WINDOW_MS
        ));

        // Changed rev -> replicate!
        let diff_rev = MachineObservedStatus {
            observed_rev: Some("rev-2".to_owned()),
            ..fresh_same.clone()
        };
        assert!(!is_machine_status_unchanged_and_fresh(
            &existing,
            &diff_rev,
            base_ms + 15_000
        ));

        // Changed generation -> replicate!
        let diff_gen = MachineObservedStatus {
            observed_generation: 339,
            ..fresh_same.clone()
        };
        assert!(!is_machine_status_unchanged_and_fresh(
            &existing,
            &diff_gen,
            base_ms + 15_000
        ));

        // Changed condition status/reason -> replicate!
        let diff_cond = MachineObservedStatus {
            conditions: vec![MachineCondition {
                status: ConditionStatus::False,
                ..ready_cond(338, base_ms + 15_000)
            }],
            ..fresh_same
        };
        assert!(!is_machine_status_unchanged_and_fresh(
            &existing,
            &diff_cond,
            base_ms + 15_000
        ));
    }
}
