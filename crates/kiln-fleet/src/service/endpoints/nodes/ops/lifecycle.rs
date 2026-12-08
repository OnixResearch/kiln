//! Machine drift reporting, spec/status mutations, pause/resume, and taints endpoints.

use std::borrow::ToOwned;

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

#[derive(serde::Deserialize)]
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

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.machine_drift.classify]
    pub(in crate::gateway) fn machines_drift(&self, now_ms: u64) -> crate::gateway::core::Handled {
        let names: Vec<String> = self
            .config
            .machines()
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        let mut pool = self.open("GET /v1/machines/drift")?;
        let reports = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_machine_drift(
                &names,
                kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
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
        let body: StatusBody = crate::gateway::core::diag::parse_body(body)?;
        let status = kiln_fleet_core::drift::MachineObservedStatus {
            machine: name.to_owned(),
            observed_rev: body.observed_rev,
            observed_generation: body.observed_generation,
            system_path: body.system_path,
            conditions: body.conditions,
            reported_ms: now_ms,
        };
        let mut pool = self.open("POST /v1/machines/{name}/status")?;
        let (report, rv) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_report_machine_status(status, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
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
