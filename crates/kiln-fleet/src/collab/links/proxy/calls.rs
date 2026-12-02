//! Pane listing, transcript reading, and terminal input operations for [`super::ScopedHcExec`].

impl super::ScopedHcExec {
    pub(super) fn list_panes(
        &self,
        host: &str,
    ) -> Result<Vec<kiln_adapter_herdr::HerdrPane>, kiln_adapter_herdr::HerdrFailure> {
        if self.backend != kiln_adapter_herdr::inventory::HerdrBackend::Hc {
            return Err(kiln_adapter_herdr::HerdrFailure {
                class: kiln_adapter_herdr::FailureClass::Rejected,
                code: None,
                detail: "per-user hc connections require the hc backend".to_owned(),
            });
        }
        let machine = self.effective_machine(host)?;
        let stdout = self.run_hc(&kiln_adapter_herdr::hc::hc_ls_args(), false)?;
        kiln_adapter_herdr::hc::decode_hc_pane_list(&stdout, &machine)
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
