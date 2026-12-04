//! Pane listing, transcript reading, and terminal input operations for [`super::ScopedHcExec`].

impl super::ScopedHcExec {
    fn run_rex(
        &self,
        machine: &kiln_adapter_herdr::inventory::HerdrMachine,
        subargs: &[String],
        is_mutation: bool,
    ) -> Result<Vec<u8>, kiln_adapter_herdr::HerdrFailure> {
        let mut full = kiln_adapter_herdr::rex::rex_global_args(machine);
        full.extend(subargs.iter().cloned());
        self.run_hc(&full, is_mutation)
    }

    fn list_rex_panes(
        &self,
        machine: &kiln_adapter_herdr::inventory::HerdrMachine,
    ) -> Result<Vec<kiln_adapter_herdr::HerdrPane>, kiln_adapter_herdr::HerdrFailure> {
        let ls_stdout =
            self.run_rex(machine, &kiln_adapter_herdr::rex::rex_ls_sessions_args(), false)?;
        let sessions = kiln_adapter_herdr::rex::decode_rex_sessions(&ls_stdout)?;
        let mut panes = Vec::new();
        let mut enriched = 0usize;
        for session in &sessions {
            let Ok(blk_stdout) = self.run_rex(
                machine,
                &kiln_adapter_herdr::rex::rex_list_blocks_args(&session.session_id),
                false,
            ) else {
                continue;
            };
            let Ok(blocks) = kiln_adapter_herdr::rex::decode_rex_terminal_blocks(&blk_stdout)
            else {
                continue;
            };
            for block in &blocks {
                if panes.len() >= kiln_adapter_herdr::client::MAX_LISTED_PANES {
                    return Ok(panes);
                }
                let mut pane = kiln_adapter_herdr::rex::base_pane_from_rex_block(session, block);
                if enriched < kiln_adapter_herdr::rex::MAX_REX_ENRICHED_BLOCKS {
                    if let Ok(out) = self.run_rex(
                        machine,
                        &kiln_adapter_herdr::rex::rex_block_call_args(
                            &session.session_id,
                            &pane.pane_id,
                            "com.superlogical.terminal.program_status",
                        ),
                        false,
                    ) {
                        kiln_adapter_herdr::rex::enrich_pane_from_rex_program_status(
                            &mut pane, &out,
                        );
                    }
                    if let Ok(out) = self.run_rex(
                        machine,
                        &kiln_adapter_herdr::rex::rex_block_call_args(
                            &session.session_id,
                            &pane.pane_id,
                            "com.superlogical.terminal.process",
                        ),
                        false,
                    ) {
                        kiln_adapter_herdr::rex::enrich_pane_from_rex_process(&mut pane, &out);
                    }
                    if let Ok(out) = self.run_rex(
                        machine,
                        &kiln_adapter_herdr::rex::rex_block_call_args(
                            &session.session_id,
                            &pane.pane_id,
                            "com.superlogical.terminal.ports",
                        ),
                        false,
                    ) {
                        kiln_adapter_herdr::rex::enrich_pane_from_rex_ports(&mut pane, &out);
                    }
                    if let Ok(out) = self.run_rex(
                        machine,
                        &kiln_adapter_herdr::rex::rex_block_call_args(
                            &session.session_id,
                            &pane.pane_id,
                            "com.superlogical.terminal.program_resume_records",
                        ),
                        false,
                    ) {
                        kiln_adapter_herdr::rex::enrich_pane_from_rex_resume_records(
                            &mut pane, &out,
                        );
                    }
                    enriched += 1;
                }
                panes.push(pane);
            }
        }
        Ok(panes)
    }

    pub(super) fn list_panes(
        &self,
        host: &str,
    ) -> Result<Vec<kiln_adapter_herdr::HerdrPane>, kiln_adapter_herdr::HerdrFailure> {
        let machine = self.effective_machine(host)?;
        match self.backend {
            kiln_adapter_herdr::inventory::HerdrBackend::Hc => {
                let stdout = self.run_hc(&kiln_adapter_herdr::hc::hc_ls_args(), false)?;
                kiln_adapter_herdr::hc::decode_hc_pane_list(&stdout, &machine)
            }
            kiln_adapter_herdr::inventory::HerdrBackend::Rex => self.list_rex_panes(&machine),
            kiln_adapter_herdr::inventory::HerdrBackend::Herdr => {
                Err(kiln_adapter_herdr::HerdrFailure {
                    class: kiln_adapter_herdr::FailureClass::Rejected,
                    code: None,
                    detail: "per-user connections require the hc or rex backend".to_owned(),
                })
            }
        }
    }

    fn observed_pane(
        &self,
        host: &str,
        pane_id: &str,
    ) -> Result<
        (
            kiln_adapter_herdr::inventory::HerdrMachine,
            kiln_adapter_herdr::HerdrPane,
        ),
        kiln_adapter_herdr::HerdrFailure,
    > {
        if !kiln_adapter_herdr::client::pane_handle(pane_id) {
            return Err(kiln_adapter_herdr::HerdrFailure {
                class: kiln_adapter_herdr::FailureClass::Rejected,
                code: None,
                detail: "pane id is invalid".to_owned(),
            });
        }
        let machine = self.effective_machine(host)?;
        let pane = self
            .list_panes(host)?
            .into_iter()
            .find(|pane| pane.pane_id == pane_id)
            .ok_or_else(|| kiln_adapter_herdr::HerdrFailure {
                class: kiln_adapter_herdr::FailureClass::Rejected,
                code: Some(kiln_adapter_herdr::client::codes::PANE_NOT_FOUND.to_owned()),
                detail: "pane is not in this host's current inventory".to_owned(),
            })?;
        Ok((machine, pane))
    }

    pub(super) fn read_observed_pane(
        &self,
        host: &str,
        pane_id: &str,
        lines: u32,
    ) -> Result<(kiln_adapter_herdr::HerdrPane, String), kiln_adapter_herdr::HerdrFailure> {
        if !(1..=kiln_adapter_herdr::client::MAX_READ_LINES).contains(&lines) {
            return Err(kiln_adapter_herdr::HerdrFailure {
                class: kiln_adapter_herdr::FailureClass::Rejected,
                code: None,
                detail: "pane line bound is invalid".to_owned(),
            });
        }
        let (machine, pane) = self.observed_pane(host, pane_id)?;
        if self.backend == kiln_adapter_herdr::inventory::HerdrBackend::Rex {
            let stdout = self.run_rex(
                &machine,
                &kiln_adapter_herdr::rex::rex_capture_args(&pane.pane_id, false),
                false,
            )?;
            return Ok((pane, String::from_utf8_lossy(&stdout).into_owned()));
        }
        let stdout = self.run_hc(
            &kiln_adapter_herdr::hc::hc_read_args(&machine, &pane.pane_id, lines),
            false,
        )?;
        let text = kiln_adapter_herdr::hc::decode_hc_read(&stdout)?;
        Ok((pane, text))
    }

    pub(super) fn read_observed_pane_ansi(
        &self,
        host: &str,
        pane_id: &str,
        lines: u32,
    ) -> Result<
        (
            kiln_adapter_herdr::HerdrPane,
            Option<kiln_adapter_herdr::PaneSize>,
            String,
        ),
        kiln_adapter_herdr::HerdrFailure,
    > {
        if !(1..=kiln_adapter_herdr::client::MAX_READ_LINES).contains(&lines) {
            return Err(kiln_adapter_herdr::HerdrFailure {
                class: kiln_adapter_herdr::FailureClass::Rejected,
                code: None,
                detail: "pane line bound is invalid".to_owned(),
            });
        }
        let (machine, pane) = self.observed_pane(host, pane_id)?;
        if self.backend == kiln_adapter_herdr::inventory::HerdrBackend::Rex {
            let size = self
                .run_rex(
                    &machine,
                    &[
                        "block".to_owned(),
                        "call".to_owned(),
                        "-b".to_owned(),
                        pane.pane_id.clone(),
                        "com.superlogical.terminal.size".to_owned(),
                    ],
                    false,
                )
                .ok()
                .and_then(|out| kiln_adapter_herdr::rex::decode_rex_pane_size(&out));
            let stdout = self.run_rex(
                &machine,
                &kiln_adapter_herdr::rex::rex_capture_args(&pane.pane_id, true),
                false,
            )?;
            return Ok((pane, size, String::from_utf8_lossy(&stdout).into_owned()));
        }
        let size = match self.run_hc(
            &kiln_adapter_herdr::hc::hc_get_args(&machine, &pane.pane_id),
            false,
        ) {
            Ok(get_stdout) => parse_pane_get_detail(&get_stdout)?,
            Err(_) => None,
        };
        let stdout = self.run_hc(
            &kiln_adapter_herdr::hc::hc_read_args(&machine, &pane.pane_id, lines),
            false,
        )?;
        let text = kiln_adapter_herdr::hc::decode_hc_read(&stdout)?;
        Ok((pane, size, text))
    }

    pub(super) fn send_window_text(
        &self,
        host: &str,
        pane_id: &str,
        text: &str,
    ) -> Result<(), kiln_adapter_herdr::HerdrFailure> {
        kiln_adapter_herdr::hc::validate_window_text(text)?;
        let (machine, pane) = self.observed_pane(host, pane_id)?;
        if self.backend == kiln_adapter_herdr::inventory::HerdrBackend::Rex {
            return self
                .run_rex(
                    &machine,
                    &kiln_adapter_herdr::rex::rex_send_args(&pane.pane_id, text),
                    true,
                )
                .map(|_| ());
        }
        self.run_hc(
            &kiln_adapter_herdr::hc::hc_send_args(&machine, &pane.pane_id, text),
            true,
        )
        .map(|_| ())
    }

    pub(super) fn send_window_keys(
        &self,
        host: &str,
        pane_id: &str,
        keys: &[String],
    ) -> Result<(), kiln_adapter_herdr::HerdrFailure> {
        kiln_adapter_herdr::hc::validate_window_keys(keys)?;
        let (machine, pane) = self.observed_pane(host, pane_id)?;
        if self.backend == kiln_adapter_herdr::inventory::HerdrBackend::Rex {
            return self
                .run_rex(
                    &machine,
                    &kiln_adapter_herdr::rex::rex_send_keys_args(&pane.pane_id, keys),
                    true,
                )
                .map(|_| ());
        }
        self.run_hc(
            &kiln_adapter_herdr::hc::hc_keys_args(&machine, &pane.pane_id, keys),
            true,
        )
        .map(|_| ())
    }

    pub(super) fn interrupt_window(
        &self,
        host: &str,
        pane_id: &str,
    ) -> Result<(), kiln_adapter_herdr::HerdrFailure> {
        let (machine, pane) = self.observed_pane(host, pane_id)?;
        if self.backend == kiln_adapter_herdr::inventory::HerdrBackend::Rex {
            return self
                .run_rex(
                    &machine,
                    &kiln_adapter_herdr::rex::rex_interrupt_args(&pane.pane_id),
                    true,
                )
                .map(|_| ());
        }
        self.run_hc(
            &kiln_adapter_herdr::hc::hc_interrupt_args(&machine, &pane.pane_id),
            true,
        )
        .map(|_| ())
    }
}

fn parse_pane_get_detail(
    get_stdout: &[u8],
) -> Result<Option<kiln_adapter_herdr::PaneSize>, kiln_adapter_herdr::HerdrFailure> {
    let Ok(detail) = serde_json::from_slice::<super::ScopedHcGetDetail>(get_stdout) else {
        return Ok(None);
    };
    if detail
        .state
        .as_deref()
        .is_some_and(|state| state != kiln_adapter_herdr::hc::HC_LIVE_STATE)
    {
        return Err(kiln_adapter_herdr::HerdrFailure {
            class: kiln_adapter_herdr::FailureClass::Rejected,
            code: Some(kiln_adapter_herdr::client::codes::PANE_NOT_FOUND.to_owned()),
            detail: "hc terminal is no longer live".to_owned(),
        });
    }
    let max_cells = u32::from(kiln_adapter_herdr::client::MAX_PANE_CELLS);
    match (detail.cols, detail.rows) {
        (Some(cols), Some(rows))
            if cols >= 1 && rows >= 1 && cols <= max_cells && rows <= max_cells =>
        {
            match (u16::try_from(cols), u16::try_from(rows)) {
                (Ok(columns), Ok(rows)) => Ok(Some(kiln_adapter_herdr::PaneSize { columns, rows })),
                _ => Ok(None),
            }
        }
        _ => Ok(None),
    }
}
