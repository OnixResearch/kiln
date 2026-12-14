//! Pure offline planners invoking `kiln_fleet_core::{autoscaler, placement}` directly.
//!
//! Used by typed Lattice workflows (`workflows/kiln-distributed-aspen.ncl`) in
//! hermetic/dry-run mode without requiring a live `kiln-fleet` HTTP server.

// r[impl kiln.aspen_molten.lattice_elastic_autoscale]

const DEFAULT_TARGET_QUEUE_PER_WORKER: u32 = 1;
const DEFAULT_SCALE_UP_COOLDOWN_MS: u64 = 60_000;
const DEFAULT_SCALE_DOWN_COOLDOWN_MS: u64 = 300_000;
const DEFAULT_MAX_SCALE_STEP: u32 = 4;
const LOCAL_PLACEMENT_SCHEMA: &str = "kiln.fleet-placement-local.v1";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalPlacementUnitInput {
    attempt: String,
    fence: u64,
    destination: String,
    repository: String,
    path: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalPlacementInput {
    units: Vec<LocalPlacementUnitInput>,
}

fn strip_local_flag(arguments: &[String]) -> Vec<String> {
    arguments
        .iter()
        .filter(|arg| arg.as_str() != "--local")
        .cloned()
        .collect()
}

fn parse_provider(
    raw: &str,
) -> Result<kiln_fleet_core::autoscaler::ComputeProviderKind, super::super::args::Usage> {
    match raw {
        "micro_vm_pool" => Ok(kiln_fleet_core::autoscaler::ComputeProviderKind::MicroVmPool),
        "cloud_api" => Ok(kiln_fleet_core::autoscaler::ComputeProviderKind::CloudApi),
        "bare_metal_wake" => Ok(kiln_fleet_core::autoscaler::ComputeProviderKind::BareMetalWake),
        "slurm" => Ok(kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm),
        "dry_run" => Ok(kiln_fleet_core::autoscaler::ComputeProviderKind::DryRun),
        _ => Err(super::super::args::Usage(
            "--provider must be micro_vm_pool, cloud_api, bare_metal_wake, slurm, or dry_run"
                .into(),
        )),
    }
}

fn optional_u32(
    parsed: &super::super::args::Flags,
    name: &str,
    default: u32,
) -> Result<u32, super::super::args::Usage> {
    if parsed.contains_key(name) {
        super::super::args::u32_flag(parsed, name)
    } else {
        Ok(default)
    }
}

fn optional_u64(
    parsed: &super::super::args::Flags,
    name: &str,
    default: u64,
) -> Result<u64, super::super::args::Usage> {
    if parsed.contains_key(name) {
        super::super::args::number(parsed, name)
    } else {
        Ok(default)
    }
}

pub(in crate::service::cmd) fn evaluate_scale_plan_local(
    arguments: &[String],
) -> Result<
    Result<kiln_fleet_core::autoscaler::AutoscaleDecision, kiln_types::Diagnostic>,
    super::super::args::Usage,
> {
    let filtered = strip_local_flag(arguments);
    let parsed = super::super::args::flags(
        &filtered,
        &[
            "--pool",
            "--provider",
            "--min",
            "--max",
            "--queue",
            "--active",
            "--idle",
        ],
        &[
            "--draining",
            "--pressure",
            "--target-queue",
            "--max-step",
            "--up-cooldown-ms",
            "--down-cooldown-ms",
            "--unit-cost-cents",
            "--budget-cents",
            "--last-scale-ms",
            "--now-ms",
        ],
    )?;

    let pressure_permille = if parsed.contains_key("--pressure") {
        let raw = super::super::args::number(&parsed, "--pressure")?;
        u16::try_from(raw)
            .map_err(|_| super::super::args::Usage("--pressure exceeds u16 range".into()))?
    } else {
        0
    };

    let spec = kiln_fleet_core::autoscaler::AutoscalePoolSpec {
        pool_id: super::super::args::required(&parsed, "--pool")?,
        provider: parse_provider(&super::super::args::required(&parsed, "--provider")?)?,
        min_workers: super::super::args::u32_flag(&parsed, "--min")?,
        max_workers: super::super::args::u32_flag(&parsed, "--max")?,
        target_queue_per_worker: optional_u32(
            &parsed,
            "--target-queue",
            DEFAULT_TARGET_QUEUE_PER_WORKER,
        )?,
        scale_up_cooldown_ms: optional_u64(
            &parsed,
            "--up-cooldown-ms",
            DEFAULT_SCALE_UP_COOLDOWN_MS,
        )?,
        scale_down_cooldown_ms: optional_u64(
            &parsed,
            "--down-cooldown-ms",
            DEFAULT_SCALE_DOWN_COOLDOWN_MS,
        )?,
        max_scale_step: optional_u32(&parsed, "--max-step", DEFAULT_MAX_SCALE_STEP)?,
        unit_cost_cents_per_hour: optional_u64(&parsed, "--unit-cost-cents", 0)?,
        max_hourly_budget_cents: optional_u64(&parsed, "--budget-cents", 0)?,
    };

    let last_scale_ms = if parsed.contains_key("--last-scale-ms") {
        Some(super::super::args::number(&parsed, "--last-scale-ms")?)
    } else {
        None
    };

    let observation = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: super::super::args::u32_flag(&parsed, "--queue")?,
        active_workers: super::super::args::u32_flag(&parsed, "--active")?,
        idle_workers: super::super::args::u32_flag(&parsed, "--idle")?,
        draining_workers: optional_u32(&parsed, "--draining", 0)?,
        pressure_permille,
        now_ms: optional_u64(&parsed, "--now-ms", 0)?,
        last_scale_ms,
    };

    Ok(kiln_fleet_core::autoscaler::plan_compute_scale(
        &spec,
        &observation,
    ))
}

pub(in crate::service::cmd) fn run_scale_plan_local(
    arguments: &[String],
) -> Result<i32, super::super::args::Usage> {
    match evaluate_scale_plan_local(arguments)? {
        Ok(decision) => {
            println!("{}", serde_json::json!({ "decision": decision }));
            Ok(super::super::EXIT_OK)
        }
        Err(diagnostic) => Ok(super::super::transport::refused(&serde_json::json!({
            "code": diagnostic.code,
            "field": diagnostic.field,
            "error": diagnostic.message,
        }))),
    }
}

pub(in crate::service::cmd) fn evaluate_placement_plan_local(
    raw_json: &str,
) -> Result<serde_json::Value, serde_json::Value> {
    let input: LocalPlacementInput = serde_json::from_str(raw_json).map_err(|error| {
        serde_json::json!({
            "code": "fleet_placement_input",
            "error": format!("invalid placement plan input JSON: {error}"),
        })
    })?;

    let mut split_units = Vec::with_capacity(input.units.len());
    let mut raw_by_attempt = std::collections::BTreeMap::new();
    for unit in &input.units {
        let attempt =
            kiln_types::ContentId::from_blake3_hex(unit.attempt.clone()).map_err(|diag| {
                serde_json::json!({
                    "code": diag.code,
                    "field": diag.field,
                    "error": diag.message,
                })
            })?;
        split_units.push(kiln_fleet_core::placement::SplitUnit {
            attempt: attempt.clone(),
            fence: unit.fence,
            destination: unit.destination.clone(),
        });
        if raw_by_attempt.insert(attempt, unit).is_some() {
            return Err(serde_json::json!({
                "code": "fleet_placement_units",
                "field": "units",
                "error": "duplicate attempt in placement plan",
            }));
        }
    }

    let request = kiln_fleet_core::placement::SplitRequest { units: split_units };
    let ordered = request.ordered().map_err(|diag| {
        serde_json::json!({
            "code": diag.code,
            "field": diag.field,
            "error": diag.message,
        })
    })?;

    let mut seen_scopes: Vec<kiln_fleet_core::FleetScope> = Vec::with_capacity(ordered.len());
    let mut destinations = std::collections::BTreeSet::new();
    let mut rendered_units = Vec::with_capacity(ordered.len());
    let mut hasher = blake3::Hasher::new();
    hasher.update(LOCAL_PLACEMENT_SCHEMA.as_bytes());
    hasher.update(&[0]);

    for split_unit in ordered {
        let Some(raw_unit) = raw_by_attempt.get(&split_unit.attempt) else {
            return Err(serde_json::json!({
                "code": "fleet_placement_units",
                "error": "ordered split unit missing from input map",
            }));
        };
        let scope =
            kiln_fleet_core::parse_scope(&raw_unit.repository, &raw_unit.path).map_err(|diag| {
                serde_json::json!({
                    "code": diag.code,
                    "field": diag.field,
                    "error": diag.message,
                })
            })?;
        if scope.path_text() == kiln_fleet_core::WHOLE_REPOSITORY_PATH {
            return Err(serde_json::json!({
                "code": "fleet_placement_overlap",
                "field": "units",
                "error": "each placement unit needs a bounded, non-whole-repository scope",
            }));
        }
        if seen_scopes
            .iter()
            .any(|prior| kiln_fleet_core::overlaps(prior, &scope))
        {
            return Err(serde_json::json!({
                "code": "fleet_placement_overlap",
                "field": "units",
                "error": "placement unit scopes overlap",
            }));
        }

        let scope_text = format!("{} {}", scope.target_text(), scope.path_text());
        hasher.update(split_unit.attempt.as_str().as_bytes());
        hasher.update(&[0]);
        hasher.update(&split_unit.fence.to_be_bytes());
        hasher.update(split_unit.destination.as_bytes());
        hasher.update(&[0]);
        hasher.update(scope_text.as_bytes());
        hasher.update(&[0]);

        destinations.insert(split_unit.destination.clone());
        seen_scopes.push(scope);
        rendered_units.push(serde_json::json!({
            "attempt": split_unit.attempt.as_str(),
            "fence": split_unit.fence,
            "destination": split_unit.destination,
            "scope": scope_text,
        }));
    }

    let identity = format!("blake3:{}", hasher.finalize().to_hex());
    let dest_list: Vec<String> = destinations.into_iter().collect();
    Ok(serde_json::json!({
        "schema": LOCAL_PLACEMENT_SCHEMA,
        "identity": identity,
        "destinations": dest_list,
        "unit_count": rendered_units.len(),
        "units": rendered_units,
    }))
}

pub(super) fn read_local_input(
    arguments: &[String],
    command_name: &str,
    io_error_code: &str,
) -> Result<Result<String, serde_json::Value>, super::super::args::Usage> {
    let local_count = arguments
        .iter()
        .filter(|arg| arg.as_str() == "--local")
        .count();
    if local_count == 0 {
        return Err(super::super::args::Usage(format!(
            "{command_name} requires --local --input <PATH>"
        )));
    }
    if local_count > 1 {
        return Err(super::super::args::Usage("--local is repeated".into()));
    }
    let filtered = strip_local_flag(arguments);
    let parsed = super::super::args::flags(&filtered, &["--input"], &[])?;
    let input_path = super::super::args::required(&parsed, "--input")?;
    match std::fs::read_to_string(&input_path) {
        Ok(content) => Ok(Ok(content)),
        Err(error) => Ok(Err(serde_json::json!({
            "code": io_error_code,
            "error": format!("failed to read {input_path}: {error}"),
        }))),
    }
}

pub(super) fn run_local_plan(
    arguments: &[String],
    command: &str,
    io_error_code: &str,
    evaluate: impl FnOnce(&str) -> Result<serde_json::Value, serde_json::Value>,
) -> Result<i32, super::super::args::Usage> {
    let raw = match read_local_input(arguments, command, io_error_code)? {
        Ok(content) => content,
        Err(error) => return Ok(super::super::transport::refused(&error)),
    };
    match evaluate(&raw) {
        Ok(plan) => {
            println!("{plan}");
            Ok(super::super::EXIT_OK)
        }
        Err(error) => Ok(super::super::transport::refused(&error)),
    }
}

pub(in crate::service::cmd) fn run_placement_plan_local(
    arguments: &[String],
) -> Result<i32, super::super::args::Usage> {
    run_local_plan(
        arguments,
        "placement-plan",
        "fleet_placement_io",
        evaluate_placement_plan_local,
    )
}
