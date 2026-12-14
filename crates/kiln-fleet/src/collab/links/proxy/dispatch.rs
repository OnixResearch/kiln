//! Forwarding facade on [`super::ScopedHcClient`] between shared and scoped backends.

impl super::ScopedHcClient {
    /// List live panes on `host`.
    ///
    /// # Errors
    /// Propagates [`kiln_adapter_herdr::HerdrFailure`].
    pub fn list_panes(
        &self,
        host: &str,
    ) -> Result<Vec<kiln_adapter_herdr::HerdrPane>, kiln_adapter_herdr::HerdrFailure> {
        match self {
            Self::Shared(client) => client.list_panes(host),
            Self::Scoped(exec) => exec.list_panes(host),
        }
    }

    /// Re-observe `host` and read plain-text pane transcript for `pane_id`.
    ///
    /// # Errors
    /// Propagates [`kiln_adapter_herdr::HerdrFailure`].
    pub fn read_observed_pane(
        &self,
        host: &str,
        pane_id: &str,
        lines: u32,
    ) -> Result<(kiln_adapter_herdr::HerdrPane, String), kiln_adapter_herdr::HerdrFailure> {
        match self {
            Self::Shared(client) => client.read_observed_pane(host, pane_id, lines),
            Self::Scoped(exec) => exec
                .read_observed_pane_inner(host, pane_id, lines, false)
                .map(|(pane, _, text)| (pane, text)),
        }
    }

    /// Re-observe `host` and read ANSI-rendered pane snapshot for `pane_id`.
    ///
    /// # Errors
    /// Propagates [`kiln_adapter_herdr::HerdrFailure`].
    pub fn read_observed_pane_ansi(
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
        match self {
            Self::Shared(client) => client.read_observed_pane_ansi(host, pane_id, lines),
            Self::Scoped(exec) => exec.read_observed_pane_inner(host, pane_id, lines, true),
        }
    }

    /// Send text to an observed pane on `host`.
    ///
    /// # Errors
    /// Propagates [`kiln_adapter_herdr::HerdrFailure`].
    pub fn send_window_text(
        &self,
        host: &str,
        pane_id: &str,
        text: &str,
    ) -> Result<(), kiln_adapter_herdr::HerdrFailure> {
        match self {
            Self::Shared(client) => client.send_window_text(host, pane_id, text),
            Self::Scoped(exec) => {
                exec.send_window_input(host, pane_id, super::calls::WindowInput::Text(text))
            }
        }
    }

    /// Send key tokens to an observed pane on `host`.
    ///
    /// # Errors
    /// Propagates [`kiln_adapter_herdr::HerdrFailure`].
    pub fn send_window_keys(
        &self,
        host: &str,
        pane_id: &str,
        keys: &[String],
    ) -> Result<(), kiln_adapter_herdr::HerdrFailure> {
        match self {
            Self::Shared(client) => client.send_window_keys(host, pane_id, keys),
            Self::Scoped(exec) => {
                exec.send_window_input(host, pane_id, super::calls::WindowInput::Keys(keys))
            }
        }
    }

    /// Interrupt an observed pane on `host`.
    ///
    /// # Errors
    /// Propagates [`kiln_adapter_herdr::HerdrFailure`].
    pub fn interrupt_window(
        &self,
        host: &str,
        pane_id: &str,
    ) -> Result<(), kiln_adapter_herdr::HerdrFailure> {
        match self {
            Self::Shared(client) => client.interrupt_window(host, pane_id),
            Self::Scoped(exec) => exec.interrupt_window(host, pane_id),
        }
    }
}
