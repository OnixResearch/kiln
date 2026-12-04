//! Host routing, child process execution, and attach-spec builders for [`super::ScopedHcExec`].

impl super::ScopedHcExec {
    pub(super) fn has_route_for(&self, host: &str) -> bool {
        if let Some(ref pinned) = self.pinned_machine {
            return pinned == host;
        }
        if self.herdr_machine_override.is_some() {
            return true;
        }
        if let Some(ref inv) = self.base_inventory {
            inv.machine(host)
                .is_some_and(|m| host == self.coordinator_machine || m.herdr_machine.is_some())
        } else {
            host == self.coordinator_machine
        }
    }

    pub(super) fn target_hosts(
        &self,
        configured_machines: &std::collections::BTreeSet<&str>,
    ) -> Vec<String> {
        if let Some(ref pinned) = self.pinned_machine {
            return vec![pinned.clone()];
        }
        if let Some(ref inv) = self.base_inventory {
            return inv
                .machines
                .iter()
                .filter(|m| {
                    m.label == self.coordinator_machine
                        || m.herdr_machine.is_some()
                        || self.herdr_machine_override.is_some()
                })
                .map(|m| m.label.clone())
                .collect();
        }
        if configured_machines.contains(self.coordinator_machine.as_str()) {
            vec![self.coordinator_machine.clone()]
        } else {
            configured_machines
                .iter()
                .map(|m| (*m).to_owned())
                .collect()
        }
    }

    pub(super) fn effective_machine(
        &self,
        host: &str,
    ) -> Result<kiln_adapter_herdr::inventory::HerdrMachine, kiln_adapter_herdr::HerdrFailure> {
        if let Some(ref pinned) = self.pinned_machine
            && pinned != host
        {
            return Err(kiln_adapter_herdr::HerdrFailure {
                class: kiln_adapter_herdr::FailureClass::Rejected,
                code: None,
                detail: format!("connection is pinned to machine `{pinned}`"),
            });
        }
        let mut machine = if let Some(ref inv) = self.base_inventory
            && let Some(found) = inv.machine(host)
        {
            found.clone()
        } else {
            kiln_adapter_herdr::inventory::HerdrMachine {
                label: host.to_owned(),
                herdr_machine: None,
                ssh_target: None,
                worktree_root: self.current_dir.to_string_lossy().into_owned(),
                repositories: std::collections::BTreeMap::new(),
                agents: Vec::new(),
            }
        };
        if let Some(ref alias) = self.herdr_machine_override {
            machine.herdr_machine = Some(alias.clone());
        }
        Ok(machine)
    }

    pub(super) fn run_hc(
        &self,
        args: &[String],
        is_mutation: bool,
    ) -> Result<Vec<u8>, kiln_adapter_herdr::HerdrFailure> {
        let mut child = crate::exec::Child::new(
            &self.executable,
            &self.current_dir,
            self.timeout_ms,
            self.max_output_bytes,
        )
        .args(args);
        for (k, v) in &self.environment {
            child = child.env(k, v);
        }
        let finished = child
            .run()
            .map_err(|detail| kiln_adapter_herdr::HerdrFailure {
                class: if is_mutation {
                    kiln_adapter_herdr::FailureClass::Unknown
                } else {
                    kiln_adapter_herdr::FailureClass::Unavailable
                },
                code: None,
                detail,
            })?;
        if !finished.succeeded() {
            let detail = crate::exec::detail(&finished.stderr);
            let detail = if detail.is_empty() {
                format!(
                    "hc exited with {}",
                    finished
                        .exit_code
                        .map_or_else(|| "a signal".to_owned(), |c| c.to_string())
                )
            } else {
                detail
            };
            return Err(kiln_adapter_herdr::HerdrFailure {
                class: kiln_adapter_herdr::FailureClass::Rejected,
                code: None,
                detail,
            });
        }
        Ok(finished.stdout)
    }

    pub(super) fn build_attach_spec(
        &self,
        host: &str,
        pane_id: &str,
        history: u32,
    ) -> Result<crate::pane_hub::PaneAttachSpec, String> {
        if !matches!(
            self.backend,
            kiln_adapter_herdr::inventory::HerdrBackend::Hc
                | kiln_adapter_herdr::inventory::HerdrBackend::Rex
        ) {
            return Err(
                "live PTY streaming requires the Herdr Core (hc) or Rex backend".to_owned(),
            );
        }
        let machine = self
            .effective_machine(host)
            .map_err(|failure| failure.detail)?;
        let args = match self.backend {
            kiln_adapter_herdr::inventory::HerdrBackend::Hc => {
                let addr = kiln_adapter_herdr::hc::hc_address(&machine, pane_id);
                let bounded_history = history.min(crate::pane_hub::PANE_STREAM_MAX_HISTORY);
                vec![
                    "attach".to_owned(),
                    "--observe".to_owned(),
                    "--history".to_owned(),
                    bounded_history.to_string(),
                    addr,
                ]
            }
            kiln_adapter_herdr::inventory::HerdrBackend::Rex => {
                kiln_adapter_herdr::rex::rex_stream_args(&machine, pane_id)
            }
            kiln_adapter_herdr::inventory::HerdrBackend::Herdr => {
                return Err(
                    "live PTY streaming requires the Herdr Core (hc) or Rex backend".to_owned(),
                );
            }
        };
        Ok(crate::pane_hub::PaneAttachSpec {
            executable: self.executable.clone(),
            args,
            env: self
                .environment
                .iter()
                .take(super::super::defs::MAX_SCOPED_ENV_VARS)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        })
    }
}
