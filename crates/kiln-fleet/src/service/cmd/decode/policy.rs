//! Parser for `config-reload` live configuration updates.

#[derive(Debug)]
struct ScannedReload {
    flags: super::super::args::Flags,
    is_from_disk: bool,
    machine_slots: Vec<serde_json::Value>,
    audiences: Vec<String>,
}

pub(in crate::service::cmd) fn parse_config_reload(
    arguments: &[String],
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    let scanned = scan_reload_args(arguments)?;
    let autonomous_reconcile =
        super::super::args::strict_bool_flag(&scanned.flags, "--autonomous-reconcile")?;
    let auto_remediate = super::super::args::strict_bool_flag(&scanned.flags, "--auto-remediate")?;
    let autonomous_rollout_enabled =
        super::super::args::strict_bool_flag(&scanned.flags, "--autonomous-rollout")?;
    let autonomous_rollout_checkout = scanned
        .flags
        .get("--autonomous-rollout-checkout")
        .map(|raw| validate_rollout_checkout_arg(raw))
        .transpose()?;
    let speculative_admission_mode = scanned
        .flags
        .get("--speculative-admission-mode")
        .map(|raw| parse_speculative_admission_mode_arg(raw))
        .transpose()?;
    let tick_ms = if scanned.flags.contains_key("--tick-ms") {
        let value = super::super::args::number(&scanned.flags, "--tick-ms")?;
        if !(kiln_fleet_core::live_policy::MIN_TICK_MS..=kiln_fleet_core::live_policy::MAX_TICK_MS)
            .contains(&value)
        {
            return Err(super::super::args::Usage(format!(
                "--tick-ms must be between {} and {}",
                kiln_fleet_core::live_policy::MIN_TICK_MS,
                kiln_fleet_core::live_policy::MAX_TICK_MS
            )));
        }
        Some(value)
    } else {
        None
    };
    let server = scanned.flags.get("--server").cloned();
    let body = build_reload_body(
        scanned,
        autonomous_reconcile,
        auto_remediate,
        autonomous_rollout_enabled,
        autonomous_rollout_checkout,
        speculative_admission_mode,
        tick_ms,
    );
    Ok(super::super::args::ParsedRequest {
        server,
        method: "POST",
        path: "/v1/config/reload".to_owned(),
        body: Some(body),
    })
}

fn scan_reload_args(arguments: &[String]) -> Result<ScannedReload, super::super::args::Usage> {
    const VALUE_FLAGS: &[&str] = &[
        "--autonomous-reconcile",
        "--auto-remediate",
        "--autonomous-rollout",
        "--autonomous-rollout-checkout",
        "--speculative-admission-mode",
        "--tick-ms",
        "--server",
    ];
    let mut parsed = super::super::args::Flags::new();
    let mut is_from_disk = false;
    let mut machine_slots =
        Vec::with_capacity(kiln_fleet_core::live_policy::MAX_LIVE_POLICY_OVERRIDES);
    let mut seen_machines = std::collections::BTreeSet::new();
    let mut audiences = Vec::with_capacity(kiln_fleet_core::live_policy::MAX_WORKLOAD_AUDIENCES);
    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "--from-disk" => {
                if is_from_disk {
                    return Err(super::super::args::Usage("--from-disk is repeated".into()));
                }
                is_from_disk = true;
            }
            "--slot" => {
                let raw = iterator.next().ok_or_else(|| {
                    super::super::args::Usage("--slot needs a MACHINE=MAX_SLOTS value".into())
                })?;
                if machine_slots.len() >= kiln_fleet_core::live_policy::MAX_LIVE_POLICY_OVERRIDES {
                    return Err(super::super::args::Usage(format!(
                        "--slot count must not exceed {}",
                        kiln_fleet_core::live_policy::MAX_LIVE_POLICY_OVERRIDES
                    )));
                }
                machine_slots.push(parse_slot_entry(raw, &mut seen_machines)?);
            }
            "--audience" => {
                let value = validate_audience_arg(iterator.next().ok_or_else(|| {
                    super::super::args::Usage("--audience needs a value".into())
                })?)?;
                if audiences.len() >= kiln_fleet_core::live_policy::MAX_WORKLOAD_AUDIENCES {
                    return Err(super::super::args::Usage(format!(
                        "--audience count must not exceed {}",
                        kiln_fleet_core::live_policy::MAX_WORKLOAD_AUDIENCES
                    )));
                }
                audiences.push(value);
            }
            name if VALUE_FLAGS.contains(&name) => {
                super::super::args::insert_unique_flag(&mut parsed, name, &mut iterator)?;
            }
            other => {
                return Err(super::super::args::Usage(format!(
                    "unknown argument {other}"
                )));
            }
        }
    }
    Ok(ScannedReload {
        flags: parsed,
        is_from_disk,
        machine_slots,
        audiences,
    })
}

fn validate_audience_arg(value: &str) -> Result<String, super::super::args::Usage> {
    if value.trim().is_empty() {
        return Err(super::super::args::Usage(
            "--audience must not be empty".into(),
        ));
    }
    Ok(value.to_owned())
}

fn validate_rollout_checkout_arg(value: &str) -> Result<String, super::super::args::Usage> {
    let path = std::path::Path::new(value);
    let has_parent = path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir));
    if !path.is_absolute()
        || has_parent
        || !kiln_fleet_core::live_policy::is_valid_rollout_checkout_path(value)
    {
        return Err(super::super::args::Usage(
            "--autonomous-rollout-checkout must be a bounded absolute path without `..` or NUL/control chars"
                .into(),
        ));
    }
    Ok(value.to_owned())
}

fn parse_speculative_admission_mode_arg(
    value: &str,
) -> Result<kiln_fleet_core::live_policy::SpeculativeAdmissionMode, super::super::args::Usage> {
    kiln_fleet_core::live_policy::SpeculativeAdmissionMode::parse_strict(value).ok_or_else(|| {
        super::super::args::Usage(
            "--speculative-admission-mode must be `dry_run_plan_only` or `admit_to_fleet_work`"
                .into(),
        )
    })
}

fn parse_slot_entry(
    raw: &str,
    seen_machines: &mut std::collections::BTreeSet<String>,
) -> Result<serde_json::Value, super::super::args::Usage> {
    let Some((machine, slots_raw)) = raw.split_once('=') else {
        return Err(super::super::args::Usage(
            "--slot must be formatted as MACHINE=MAX_SLOTS".into(),
        ));
    };
    if machine.is_empty()
        || machine.len() > kiln_fleet_core::live_policy::MAX_MACHINE_LABEL_BYTES
        || !machine.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(super::super::args::Usage(
            "--slot machine must be a bounded non-empty ASCII token".into(),
        ));
    }
    if !seen_machines.insert(machine.to_owned()) {
        return Err(super::super::args::Usage(format!(
            "--slot machine {machine} is duplicated"
        )));
    }
    let max_slots = slots_raw.parse::<u32>().map_err(|_| {
        super::super::args::Usage("--slot MAX_SLOTS must be a non-negative integer".into())
    })?;
    if max_slots > kiln_fleet_core::live_policy::MAX_MACHINE_SLOT_CAP {
        return Err(super::super::args::Usage(format!(
            "--slot MAX_SLOTS must not exceed {}",
            kiln_fleet_core::live_policy::MAX_MACHINE_SLOT_CAP
        )));
    }
    Ok(serde_json::json!({ "machine": machine, "max_slots": max_slots }))
}

fn build_reload_body(
    scanned: ScannedReload,
    autonomous_reconcile: Option<bool>,
    auto_remediate: Option<bool>,
    autonomous_rollout_enabled: Option<bool>,
    autonomous_rollout_checkout: Option<String>,
    speculative_admission_mode: Option<kiln_fleet_core::live_policy::SpeculativeAdmissionMode>,
    tick_ms: Option<u64>,
) -> serde_json::Value {
    let mut body = serde_json::json!({});
    if let Some(object) = body.as_object_mut() {
        if scanned.is_from_disk {
            object.insert("reload_from_disk".into(), serde_json::json!(true));
        }
        if !scanned.machine_slots.is_empty() {
            object.insert(
                "machine_slots".into(),
                serde_json::Value::Array(scanned.machine_slots),
            );
        }
        if let Some(is_enabled) = autonomous_reconcile {
            object.insert("autonomous_reconcile".into(), serde_json::json!(is_enabled));
        }
        if let Some(is_enabled) = auto_remediate {
            object.insert("auto_remediate".into(), serde_json::json!(is_enabled));
        }
        if let Some(is_enabled) = autonomous_rollout_enabled {
            object.insert(
                "autonomous_rollout_enabled".into(),
                serde_json::json!(is_enabled),
            );
        }
        if let Some(checkout) = autonomous_rollout_checkout {
            object.insert(
                "autonomous_rollout_checkout".into(),
                serde_json::json!(checkout),
            );
        }
        if let Some(mode) = speculative_admission_mode {
            object.insert(
                "speculative_admission_mode".into(),
                serde_json::json!(mode.as_str()),
            );
        }
        if let Some(value) = tick_ms {
            object.insert("tick_ms".into(), serde_json::json!(value));
        }
        if !scanned.audiences.is_empty() {
            object.insert(
                "workload_identity_audiences".into(),
                serde_json::json!(scanned.audiences),
            );
        }
    }
    body
}
