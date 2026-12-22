//! Pure projection of host pressure samples onto `host-control-core` contracts.

/// Transport-neutral host observation projected through `host-control-core`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostControlObservation {
    pub selector_wire: host_control_core::wire::SelectorWire,
    pub selector: host_control_core::HostSelector,
    pub resource: host_control_core::HostTopologyResource,
    pub snapshot: host_control_core::HostTopologySnapshot,
    pub output: host_control_core::HostOutputView,
}

fn is_pressure_contended(pressure: &kiln_adapter_herdr::HostPressure) -> bool {
    pressure.cpu_permille >= super::limits::PRESSURE_CONTENDED_PERMILLE
        || pressure.memory_permille >= super::limits::PRESSURE_CONTENDED_PERMILLE
        || pressure
            .effective_gpu_permille()
            .is_some_and(|gpu| gpu >= super::limits::PRESSURE_CONTENDED_PERMILLE)
}

fn build_output_view(
    pressure: &kiln_adapter_herdr::HostPressure,
) -> Result<host_control_core::HostOutputView, host_control_core::HostControlError> {
    let gpu_text = pressure
        .effective_gpu_permille()
        .map_or_else(|| "none".to_owned(), |gpu| gpu.to_string());
    let summary = match &pressure.compute_offer {
        Some(offer) => format!(
            "cpu_permille={} memory_permille={} gpu_permille={} observed_at_ms={} gres_gpus={} gres_vram_headroom_mib={}",
            pressure.cpu_permille,
            pressure.memory_permille,
            gpu_text,
            pressure.observed_at_ms,
            offer.attached_compute_gpu_count(),
            offer.attached_vram_headroom_mib(),
        ),
        None => format!(
            "cpu_permille={} memory_permille={} gpu_permille={} observed_at_ms={}",
            pressure.cpu_permille, pressure.memory_permille, gpu_text, pressure.observed_at_ms
        ),
    };
    host_control_core::HostOutputView::new(host_control_core::HostOutputReadDraft {
        source: "detector_safe",
        body: &summary,
        visible_line_budget: super::limits::HOST_PRESSURE_LINE_BUDGET,
        redaction_status: "clean",
        full_output_reference: None,
    })
}

/// Project a sampled [`kiln_adapter_herdr::HostPressure`] and machine label into
/// `host-control-core`'s transport-neutral observation contract.
///
/// # Errors
/// Returns [`host_control_core::HostControlError`] when `machine` is invalid/oversized/contains NUL
/// or `pressure` fails permille bounds validation.
pub fn project_host_control_observation(
    machine: &str,
    pressure: &kiln_adapter_herdr::HostPressure,
) -> Result<HostControlObservation, host_control_core::HostControlError> {
    if let Err(reason) = pressure.validate() {
        return Err(host_control_core::HostControlError::UnsupportedValue {
            field: "host_pressure",
            value: reason.to_owned(),
        });
    }

    let selector_wire = host_control_core::wire::SelectorWire {
        host_id: machine.to_owned(),
        resource_id: super::limits::HOST_PRESSURE_RESOURCE_ID.to_owned(),
        kind: "workspace".to_owned(),
        lifetime: "live".to_owned(),
        revision: pressure.observed_at_ms,
    };
    let selector = selector_wire.validate()?;

    let is_contended = is_pressure_contended(pressure);
    let status = if is_contended { "waiting" } else { "running" };
    let resource = host_control_core::HostTopologyResource::validate(
        host_control_core::HostTopologyResourceDraft {
            selector: &selector,
            label: Some(super::limits::HOST_PRESSURE_RESOURCE_ID),
            cwd_summary: None,
            provenance_summary: Some("kiln-fleet/telemetry"),
            focused: false,
            status: Some(status),
        },
    )?;

    let snapshot = host_control_core::HostTopologySnapshot::validate(
        host_control_core::HostTopologySnapshotDraft {
            host_id: machine,
            revision: pressure.observed_at_ms,
            selectors: std::slice::from_ref(&selector),
            labels: &[super::limits::HOST_PRESSURE_RESOURCE_ID],
            supported_operations: &["read"],
        },
    )?;
    let output = build_output_view(pressure)?;

    Ok(HostControlObservation {
        selector_wire,
        selector,
        resource,
        snapshot,
        output,
    })
}

/// Project a sampled [`kiln_adapter_herdr::HostPressure`] and machine label into a validated
/// [`host_control_core::HostTopologySnapshot`].
///
/// # Errors
/// Returns [`host_control_core::HostControlError`] when `machine` or `pressure` violates contract bounds.
pub fn to_host_control_snapshot(
    machine: &str,
    pressure: &kiln_adapter_herdr::HostPressure,
) -> Result<host_control_core::HostTopologySnapshot, host_control_core::HostControlError> {
    project_host_control_observation(machine, pressure).map(|observation| observation.snapshot)
}
