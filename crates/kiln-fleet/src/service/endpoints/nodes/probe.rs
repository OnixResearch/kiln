//! Machine load/pressure observation, herdr-core observation loop, repositories, and drain control.

use std::borrow::ToOwned;

/// Upper bound on reconnect attempts for the long-lived `herdr-core` observer thread.
const MAX_CORE_OBSERVE_RECONNECTS: u64 = 1_000_000_000;
const CORE_RECONNECT_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MachineDrainBody {
    #[serde(rename = "draining")]
    is_draining: bool,
    #[serde(default = "crate::runtime::default_none")]
    reason: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    request_id: Option<String>,
}

struct DrainMutation<'a> {
    actor: &'a str,
    target: &'a str,
    is_draining: bool,
    reason: Option<String>,
    request_id: Option<String>,
    now_ms: u64,
}

impl crate::gateway::core::Service {
    pub(crate) fn configure_machine_observations(
        &self,
        inventory: &kiln_adapter_herdr::HerdrInventory,
    ) {
        if let Ok(mut observations) = self.machine_observations.lock() {
            *observations = inventory
                .machines
                .iter()
                .map(|machine| {
                    (
                        machine.label.clone(),
                        crate::gateway::core::MachineObservation {
                            // Only the coordinator can be reached via the local Herdr session.
                            has_route: machine.label == self.config.machine
                                || machine.herdr_machine.is_some(),
                            observed_at_ms: None,
                            last_seen_at_ms: None,
                            sessions: None,
                            load: None,
                            pressure: None,
                        },
                    )
                })
                .collect();
        }
    }

    pub(crate) fn record_machine_load(
        &self,
        machine: &str,
        sessions: Option<usize>,
        load: kiln_adapter_herdr::MachineLoad,
    ) {
        if let Ok(mut observations) = self.machine_observations.lock()
            && let Some(observation) = observations.get_mut(machine)
            && observation.has_route
        {
            let now_ms = (self.clock)();
            observation.observed_at_ms = Some(now_ms);
            if sessions.is_some() {
                observation.last_seen_at_ms = Some(now_ms);
            }
            observation.sessions = sessions;
            observation.load = Some(load);
        }
    }

    pub(crate) fn record_machine_pressure(
        &self,
        machine: &str,
        pressure: kiln_adapter_herdr::HostPressure,
    ) {
        if let Ok(mut observations) = self.machine_observations.lock()
            && let Some(observation) = observations.get_mut(machine)
            && observation.has_route
        {
            observation.pressure = Some(pressure);
        }
    }

    pub(crate) fn observe_core(&self) {
        let Some(config) = &self.config.herdr_core else {
            return;
        };
        let mut last_error = None;
        for _ in 0..MAX_CORE_OBSERVE_RECONNECTS {
            let result = crate::core_observer::observe(
                &config.socket,
                &config.version,
                &config.hosts,
                |value| {
                    if value.is_some() && last_error.take().is_some() {
                        crate::log::info("core.observation_restored", serde_json::json!({}));
                    }
                    if let Ok(mut observations) = self.core_observations.lock() {
                        observations.update(value, (self.clock)());
                    }
                },
            );
            if let Ok(mut observations) = self.core_observations.lock() {
                observations.update(None, (self.clock)());
            }
            if let Err(reason) = result
                && last_error != Some(reason)
            {
                crate::log::warn(
                    "core.observation_unavailable",
                    serde_json::json!({ "reason": reason }),
                );
                last_error = Some(reason);
            }
            std::thread::sleep(CORE_RECONNECT_DELAY);
        }
    }

    // r[impl kiln.fleet.local_copy_census]
    pub(in crate::gateway) fn repositories(
        &self,
        query: Option<&str>,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        if query.is_some() {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "repositories route accepts no query parameters",
            ));
        }
        let herdr = self.herdr_client();
        let response = crate::repositories::collect_repositories(
            &self.config,
            herdr
                .as_ref()
                .map(kiln_adapter_herdr::HerdrClient::inventory),
            now_ms,
        );
        Ok(crate::http::Response::new(200, serde_json::json!(response)))
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    pub(in crate::gateway) fn drain_machine(
        &self,
        machine: &str,
        name: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        if !crate::config::machine_label(name) {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_machine_invalid",
                "machine name must be a lowercase label",
            ));
        }
        if !self.config.machines().contains(name) {
            return Err(crate::gateway::core::err_reply(
                404,
                "fleet_machine_unknown",
                format!("unknown fleet machine {name}"),
            ));
        }
        let body: MachineDrainBody = crate::gateway::core::diag::parse_body(body)?;
        let reason = crate::controls::validate_reason(body.reason.as_deref())
            .map_err(|error| crate::gateway::core::err_reply(400, "fleet_body", error))?;
        let request_id = crate::controls::validate_request_id(body.request_id.as_deref())
            .map_err(|error| crate::gateway::core::err_reply(400, "fleet_body", error))?;
        let response_json = self.apply_machine_drain(DrainMutation {
            actor: machine,
            target: name,
            is_draining: body.is_draining,
            reason,
            request_id,
            now_ms,
        })?;
        crate::log::info(
            "api.machine_drain",
            serde_json::json!({ "target": name, "draining": body.is_draining, "actor": machine }),
        );
        Ok(crate::http::Response::new(200, response_json))
    }

    fn apply_machine_drain(
        &self,
        mutation: DrainMutation<'_>,
    ) -> Result<serde_json::Value, crate::gateway::core::ReplyErr> {
        let hash = crate::controls::payload_hash(&serde_json::json!({
            "draining": mutation.is_draining,
            "reason": &mutation.reason,
        }));
        let req_key = mutation
            .request_id
            .as_ref()
            .map(|id| format!("drain:{}:{id}", mutation.target));
        self.controls
            .mutate(|controls| {
                if let Some(key) = &req_key {
                    match controls.lookup_request(key, &hash) {
                        Ok(Some(cached)) => return Ok(cached.clone()),
                        Ok(None) => {}
                        Err(crate::controls::RequestIdConflict) => {
                            return Err("request_id_conflict".to_owned());
                        }
                    }
                }
                controls.set_machine_drain(
                    mutation.target,
                    mutation.is_draining,
                    mutation.reason.clone(),
                    mutation.actor,
                    mutation.now_ms,
                );
                let drain = controls.drain_record(mutation.target);
                let reply = serde_json::json!({
                    "machine": mutation.target,
                    "draining": drain.is_some(),
                    "drain_reason": drain.and_then(|record| record.reason.clone()),
                    "drained_at_ms": drain.map(|record| record.updated_at_ms),
                    "request_id": mutation.request_id,
                });
                if let Some(key) = req_key {
                    controls.record_request(key, hash, reply.clone());
                }
                Ok(reply)
            })
            .map_err(|error| {
                if error == "request_id_conflict" {
                    crate::gateway::core::err_reply(
                        409,
                        "fleet_request_id_conflict",
                        "request_id already used with a different drain payload",
                    )
                } else {
                    crate::gateway::core::err_reply(500, "fleet_controls_persist", error)
                }
            })
    }
}
