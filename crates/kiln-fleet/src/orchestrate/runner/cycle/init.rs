//! Inventory validation and Herdr/Capturer initialization for [`super::Dispatcher`].

pub(super) fn load_herdr_and_capturer(
    config: &crate::config::FleetConfig,
) -> Result<
    (
        Option<kiln_adapter_herdr::HerdrClient>,
        Option<crate::capture::Capturer>,
    ),
    String,
> {
    let raw = crate::config::read_bounded(
        &config.inventory,
        super::super::helpers::constants::MAX_INVENTORY_BYTES,
    )?;
    let inventory = kiln_adapter_herdr::HerdrInventory::from_json(
        std::str::from_utf8(&raw).map_err(|_| "inventory is not UTF-8".to_owned())?,
    )?;
    validate_inventory_machines(&inventory, config)?;
    let mut environment: Vec<(std::ffi::OsString, std::ffi::OsString)> = inventory
        .environment
        .entries()
        .into_iter()
        .map(|(name, value)| {
            (
                std::ffi::OsString::from(name),
                std::ffi::OsString::from(value),
            )
        })
        .collect();
    super::super::effects::boot::merge_host_mantle_env(&inventory, &mut environment);
    let capturer = config
        .capture
        .clone()
        .map(|capture| crate::capture::Capturer::new(capture, environment));
    Ok((
        Some(kiln_adapter_herdr::HerdrClient::new(inventory)?),
        capturer,
    ))
}

fn validate_inventory_machines(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    config: &crate::config::FleetConfig,
) -> Result<(), String> {
    let machines = config.machines();
    if let Some(unknown) = inventory
        .machines
        .iter()
        .find(|machine| !machines.contains(machine.label.as_str()))
    {
        return Err(format!(
            "inventory machine {} is neither the coordinator nor a peer, so its handoffs could not be authenticated",
            unknown.label
        ));
    }
    if let Some(unreachable) = inventory
        .machines
        .iter()
        .find(|machine| machine.ssh_target.is_none() && machine.label != config.machine)
    {
        return Err(format!(
            "inventory machine {} has no ssh_target, so Kiln could not fetch its handoffs",
            unreachable.label
        ));
    }
    Ok(())
}
