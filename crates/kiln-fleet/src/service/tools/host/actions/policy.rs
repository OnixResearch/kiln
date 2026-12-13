//! Live configuration reload request validation and builder.

pub(super) fn build_config_reload(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let body = build_reload_body(arguments)?;
    Ok(super::json_post("/v1/config/reload".to_owned(), body))
}

fn build_reload_body(arguments: &serde_json::Value) -> Result<serde_json::Value, String> {
    let mut body = serde_json::json!({});
    let Some(object) = body.as_object_mut() else {
        return Ok(body);
    };
    if let Some(raw_from_disk) = arguments.get("reload_from_disk") {
        let is_from_disk = raw_from_disk
            .as_bool()
            .ok_or("kiln_config_reload reload_from_disk must be a boolean")?;
        object.insert("reload_from_disk".into(), serde_json::json!(is_from_disk));
    }
    if let Some(raw_slots) = arguments.get("machine_slots") {
        let validated = parse_machine_slots(raw_slots)?;
        object.insert("machine_slots".into(), serde_json::Value::Array(validated));
    }
    if let Some(raw_reconcile) = arguments.get("autonomous_reconcile") {
        let should_reconcile = raw_reconcile
            .as_bool()
            .ok_or("kiln_config_reload autonomous_reconcile must be a boolean")?;
        object.insert(
            "autonomous_reconcile".into(),
            serde_json::json!(should_reconcile),
        );
    }
    if let Some(raw_remediate) = arguments.get("auto_remediate") {
        let should_remediate = raw_remediate
            .as_bool()
            .ok_or("kiln_config_reload auto_remediate must be a boolean")?;
        object.insert("auto_remediate".into(), serde_json::json!(should_remediate));
    }
    if let Some(raw_rollout) = arguments.get("autonomous_rollout_enabled") {
        let is_rollout_enabled = raw_rollout
            .as_bool()
            .ok_or("kiln_config_reload autonomous_rollout_enabled must be a boolean")?;
        object.insert(
            "autonomous_rollout_enabled".into(),
            serde_json::json!(is_rollout_enabled),
        );
    }
    if let Some(raw_checkout) = arguments.get("autonomous_rollout_checkout") {
        let checkout = parse_rollout_checkout(raw_checkout)?;
        object.insert("autonomous_rollout_checkout".into(), checkout);
    }
    if let Some(raw_mode) = arguments.get("speculative_admission_mode") {
        let mode = parse_speculative_admission_mode(raw_mode)?;
        object.insert(
            "speculative_admission_mode".into(),
            serde_json::json!(mode.as_str()),
        );
    }
    if let Some(raw_tick) = arguments.get("tick_ms") {
        let tick_ms = parse_tick_ms(raw_tick)?;
        object.insert("tick_ms".into(), serde_json::json!(tick_ms));
    }
    if let Some(raw_audiences) = arguments.get("workload_identity_audiences") {
        let audiences = parse_audiences(raw_audiences)?;
        object.insert(
            "workload_identity_audiences".into(),
            serde_json::Value::Array(audiences),
        );
    }
    Ok(body)
}

fn parse_machine_slots(raw_slots: &serde_json::Value) -> Result<Vec<serde_json::Value>, String> {
    let slots = raw_slots
        .as_array()
        .ok_or("kiln_config_reload machine_slots must be an array")?;
    let max_overrides = kiln_fleet_core::live_policy::MAX_LIVE_POLICY_OVERRIDES;
    if slots.len() > max_overrides {
        return Err(format!(
            "kiln_config_reload machine_slots exceeds {max_overrides}"
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut validated = Vec::with_capacity(slots.len());
    for entry in slots {
        validated.push(parse_slot_entry(entry, &mut seen)?);
    }
    Ok(validated)
}

fn parse_slot_entry<'a>(
    entry: &'a serde_json::Value,
    seen: &mut std::collections::BTreeSet<&'a str>,
) -> Result<serde_json::Value, String> {
    let max_label_bytes = kiln_fleet_core::live_policy::MAX_MACHINE_LABEL_BYTES;
    let machine = entry
        .get("machine")
        .and_then(serde_json::Value::as_str)
        .filter(|value| {
            !value.is_empty()
                && value.len() <= max_label_bytes
                && value.bytes().all(|byte| byte.is_ascii_graphic())
        })
        .ok_or("kiln_config_reload machine_slots entries need a valid string machine")?;
    if !seen.insert(machine) {
        return Err(format!(
            "kiln_config_reload duplicate machine slot override {machine}"
        ));
    }
    let max_slots = entry
        .get("max_slots")
        .and_then(serde_json::Value::as_u64)
        .ok_or("kiln_config_reload machine_slots entries need an integer max_slots")?;
    let slot_cap = kiln_fleet_core::live_policy::MAX_MACHINE_SLOT_CAP;
    if max_slots > u64::from(slot_cap) {
        return Err(format!(
            "kiln_config_reload max_slots must not exceed {slot_cap}"
        ));
    }
    Ok(serde_json::json!({ "machine": machine, "max_slots": max_slots }))
}

fn parse_tick_ms(raw_tick: &serde_json::Value) -> Result<u64, String> {
    let tick_ms = raw_tick
        .as_u64()
        .ok_or("kiln_config_reload tick_ms must be an integer")?;
    let min_tick = kiln_fleet_core::live_policy::MIN_TICK_MS;
    let max_tick = kiln_fleet_core::live_policy::MAX_TICK_MS;
    if !(min_tick..=max_tick).contains(&tick_ms) {
        return Err(format!(
            "kiln_config_reload tick_ms must be between {min_tick} and {max_tick}"
        ));
    }
    Ok(tick_ms)
}

fn parse_audiences(raw_audiences: &serde_json::Value) -> Result<Vec<serde_json::Value>, String> {
    let audiences = raw_audiences
        .as_array()
        .ok_or("kiln_config_reload workload_identity_audiences must be an array")?;
    let max_audiences = kiln_fleet_core::live_policy::MAX_WORKLOAD_AUDIENCES;
    if audiences.len() > max_audiences {
        return Err(format!(
            "kiln_config_reload workload_identity_audiences exceeds {max_audiences}"
        ));
    }
    if !audiences
        .iter()
        .all(|item| item.as_str().is_some_and(|value| !value.trim().is_empty()))
    {
        return Err(
            "kiln_config_reload workload_identity_audiences entries must be non-empty strings"
                .to_owned(),
        );
    }
    Ok(audiences.clone())
}

fn parse_rollout_checkout(raw_checkout: &serde_json::Value) -> Result<serde_json::Value, String> {
    if raw_checkout.is_null() {
        return Ok(serde_json::Value::Null);
    }
    let raw = raw_checkout
        .as_str()
        .ok_or("kiln_config_reload autonomous_rollout_checkout must be a string or null")?;
    let path = std::path::Path::new(raw);
    let has_parent = path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir));
    if !path.is_absolute()
        || has_parent
        || !kiln_fleet_core::live_policy::is_valid_rollout_checkout_path(raw)
    {
        return Err(
            "kiln_config_reload autonomous_rollout_checkout must be a bounded absolute path without `..` or NUL/control chars"
                .to_owned(),
        );
    }
    Ok(serde_json::json!(raw))
}

fn parse_speculative_admission_mode(
    raw_mode: &serde_json::Value,
) -> Result<kiln_fleet_core::live_policy::SpeculativeAdmissionMode, String> {
    let raw = raw_mode
        .as_str()
        .ok_or("kiln_config_reload speculative_admission_mode must be a string")?;
    kiln_fleet_core::live_policy::SpeculativeAdmissionMode::parse_strict(raw).ok_or_else(|| {
        "kiln_config_reload speculative_admission_mode must be `dry_run_plan_only` or `admit_to_fleet_work`"
            .to_owned()
    })
}
