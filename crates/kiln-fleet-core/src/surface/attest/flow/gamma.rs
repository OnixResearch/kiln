use alloc::string::ToString;

/// Active pane floor-control lease observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PaneControlHolder<'a> {
    pub holder: &'a str,
    pub expires_ms: u64,
}

fn pane_held_by_other(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    holder: Option<&PaneControlHolder<'_>>,
    now_ms: u64,
) -> Option<alloc::string::String> {
    let lease = holder?;
    let name = lease.holder.trim();
    if name.is_empty() || lease.expires_ms <= now_ms {
        return None;
    }
    if name.eq_ignore_ascii_case(auth.principal) || name.eq_ignore_ascii_case(auth.machine) {
        return None;
    }
    Some(name.to_string())
}

/// Input parameters for proving pane floor-control acquisition.
#[derive(Clone, Copy, Debug)]
pub struct PaneControlAcquireInput<'a> {
    pub machine: &'a str,
    pub pane_id: &'a str,
    pub current_holder: Option<&'a PaneControlHolder<'a>>,
    pub now_ms: u64,
    pub force: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaneControlAcquirePayload {
    pub machine: crate::wire_types::MachineLabel,
    pub pane_id: crate::wire_types::PaneHandle,
    pub force: bool,
}
pub type VerifiedPaneControlAcquire =
    crate::surface::attest::VerifiedAction<PaneControlAcquirePayload>;

/// Prove that acquiring floor control on a pane is authorized and uncontested (unless admin-forced).
pub fn prove_pane_control_acquire(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &PaneControlAcquireInput<'_>,
) -> Result<VerifiedPaneControlAcquire, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::PaneControl, None)?;
    let machine = crate::surface::attest::primer::epsilon::validate_machine_label(input.machine)?;
    let pane_id = crate::wire_types::PaneHandle::parse(input.pane_id.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "pane_id",
            detail,
        }
    })?;
    if let Some(holder) = pane_held_by_other(auth, input.current_holder, input.now_ms)
        && !(input.force && auth.is_admin())
    {
        return Err(crate::surface::attest::ActionBlock::PaneControlHeldByOther { holder });
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        PaneControlAcquirePayload {
            machine,
            pane_id,
            force: input.force,
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaneControlReleasePayload {
    pub machine: crate::wire_types::MachineLabel,
    pub pane_id: crate::wire_types::PaneHandle,
}
pub type VerifiedPaneControlRelease =
    crate::surface::attest::VerifiedAction<PaneControlReleasePayload>;

/// Prove that releasing floor control on a pane is authorized.
pub fn prove_pane_control_release(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    machine: &str,
    pane_id: &str,
    current_holder: Option<&PaneControlHolder<'_>>,
    now_ms: u64,
) -> Result<VerifiedPaneControlRelease, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::PaneControl, None)?;
    let machine = crate::surface::attest::primer::epsilon::validate_machine_label(machine)?;
    let pane_id = crate::wire_types::PaneHandle::parse(pane_id.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "pane_id",
            detail,
        }
    })?;
    if let Some(holder) = pane_held_by_other(auth, current_holder, now_ms)
        && !auth.is_admin()
    {
        return Err(crate::surface::attest::ActionBlock::PaneControlHeldByOther { holder });
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        PaneControlReleasePayload { machine, pane_id },
    ))
}

/// Kind of interactive terminal input delivered to a live pane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaneInputKind {
    SendText,
    SendKeys,
    Interrupt,
    Paste,
}

/// Input parameters for proving interactive pane window input delivery.
#[derive(Clone, Copy, Debug)]
pub struct PaneWindowInputSpec<'a> {
    pub machine: &'a str,
    pub pane_id: &'a str,
    pub current_holder: Option<&'a PaneControlHolder<'a>>,
    pub now_ms: u64,
    pub kind: PaneInputKind,
    pub text: Option<&'a str>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaneWindowInputPayload {
    pub machine: crate::wire_types::MachineLabel,
    pub pane_id: crate::wire_types::PaneHandle,
    pub kind: PaneInputKind,
    pub text: Option<alloc::string::String>,
}
pub type VerifiedPaneWindowInput = crate::surface::attest::VerifiedAction<PaneWindowInputPayload>;

/// Prove that sending input to a pane is authorized and not blocked by another
/// active principal's floor-control lease.
pub fn prove_pane_window_input(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &PaneWindowInputSpec<'_>,
) -> Result<VerifiedPaneWindowInput, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::PaneControl, None)?;
    let machine = crate::surface::attest::primer::epsilon::validate_machine_label(input.machine)?;
    let pane_id = crate::wire_types::PaneHandle::parse(input.pane_id.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "pane_id",
            detail,
        }
    })?;
    if let Some(holder) = pane_held_by_other(auth, input.current_holder, input.now_ms) {
        return Err(crate::surface::attest::ActionBlock::PaneControlHeldByOther { holder });
    }
    let validated_text = match input.kind {
        PaneInputKind::SendText | PaneInputKind::SendKeys | PaneInputKind::Paste => {
            let raw =
                input
                    .text
                    .ok_or_else(|| crate::surface::attest::ActionBlock::InvalidInput {
                        field: "text",
                        detail: "input text must be provided".to_string(),
                    })?;
            Some(
                crate::surface::attest::primer::epsilon::validate_bounded_text(
                    raw,
                    "text",
                    crate::surface::attest::MAX_PANE_INPUT_BYTES,
                    true,
                )?,
            )
        }
        PaneInputKind::Interrupt => None,
    };
    Ok(crate::surface::attest::VerifiedAction::new(
        PaneWindowInputPayload {
            machine,
            pane_id,
            kind: input.kind,
            text: validated_text,
        },
    ))
}
