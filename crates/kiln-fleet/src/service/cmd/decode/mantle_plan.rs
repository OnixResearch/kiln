//! Pure offline planner invoking `kiln_fleet_core::mantle_exec`.
//!
//! Exposes `plan_attempt_mantle_env`, `plan_query_blast_radius`, `plan_test_cached`,
//! `plan_remote_arch_route`, and `extract_flake_replay_record` via
//! `kiln-fleet mantle-plan --local --input PATH` for deterministic fleet testing and automation.

const LOCAL_MANTLE_PLAN_SCHEMA: &str = "kiln.fleet-mantle-plan-local.v1";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalRemoteRouteInput {
    target_arch: kiln_fleet_core::speculative_build::TargetArch,
    builders: Vec<kiln_fleet_core::mantle_exec::RemoteBuilderCandidate>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalMantlePlanInput {
    #[serde(default)]
    host_facts: Option<kiln_fleet_core::mantle_exec::MantleHostFacts>,
    #[serde(default)]
    blast_radius: Option<kiln_fleet_core::mantle_exec::BlastRadiusInput>,
    #[serde(default)]
    test_cached: Option<kiln_fleet_core::mantle_exec::TestCachedPlanInput>,
    #[serde(default)]
    remote_route: Option<LocalRemoteRouteInput>,
    #[serde(default)]
    flake_replay_json: Option<String>,
}

fn map_mantle_error(
    section: &str,
    error: kiln_fleet_core::mantle_exec::MantleExecError,
) -> serde_json::Value {
    serde_json::json!({
        "code": "fleet_mantle_invalid",
        "section": section,
        "error": error.to_string(),
        "detail": error,
    })
}

pub(crate) fn evaluate_mantle_plan_local(
    raw_json: &str,
) -> Result<serde_json::Value, serde_json::Value> {
    let input: LocalMantlePlanInput = serde_json::from_str(raw_json).map_err(|error| {
        serde_json::json!({
            "code": "fleet_mantle_input",
            "error": format!("invalid mantle plan input JSON: {error}"),
        })
    })?;

    if input.host_facts.is_none()
        && input.blast_radius.is_none()
        && input.test_cached.is_none()
        && input.remote_route.is_none()
        && input.flake_replay_json.is_none()
    {
        return Err(serde_json::json!({
            "code": "fleet_mantle_input",
            "error": "mantle-plan input must include at least one of host_facts, blast_radius, test_cached, remote_route, or flake_replay_json",
        }));
    }

    let mut out = serde_json::Map::new();
    out.insert(
        "schema".to_owned(),
        serde_json::Value::String(LOCAL_MANTLE_PLAN_SCHEMA.to_owned()),
    );

    let mut non_claims = std::collections::BTreeSet::new();

    if let Some(host_facts) = &input.host_facts {
        let planned = kiln_fleet_core::mantle_exec::plan_attempt_mantle_env(host_facts)
            .map_err(|err| map_mantle_error("host_facts", err))?;
        out.insert(
            "attempt_env".to_owned(),
            serde_json::to_value(planned).map_err(|err| {
                serde_json::json!({
                    "code": "fleet_mantle_encode",
                    "error": format!("failed to serialize attempt_env: {err}"),
                })
            })?,
        );
    }

    if let Some(blast_input) = &input.blast_radius {
        let planned = kiln_fleet_core::mantle_exec::plan_query_blast_radius(blast_input)
            .map_err(|err| map_mantle_error("blast_radius", err))?;
        for non_claim in &planned.non_claims {
            non_claims.insert(non_claim.clone());
        }
        out.insert(
            "blast_radius".to_owned(),
            serde_json::to_value(planned).map_err(|err| {
                serde_json::json!({
                    "code": "fleet_mantle_encode",
                    "error": format!("failed to serialize blast_radius: {err}"),
                })
            })?,
        );
    }

    if let Some(test_input) = &input.test_cached {
        let planned = kiln_fleet_core::mantle_exec::plan_test_cached(test_input)
            .map_err(|err| map_mantle_error("test_cached", err))?;
        out.insert(
            "test_cached".to_owned(),
            serde_json::to_value(planned).map_err(|err| {
                serde_json::json!({
                    "code": "fleet_mantle_encode",
                    "error": format!("failed to serialize test_cached: {err}"),
                })
            })?,
        );
    }

    if let Some(route_input) = &input.remote_route {
        let planned = kiln_fleet_core::mantle_exec::plan_remote_arch_route(
            route_input.target_arch,
            &route_input.builders,
        )
        .map_err(|err| map_mantle_error("remote_route", err))?;
        out.insert(
            "remote_route".to_owned(),
            serde_json::to_value(planned).map_err(|err| {
                serde_json::json!({
                    "code": "fleet_mantle_encode",
                    "error": format!("failed to serialize remote_route: {err}"),
                })
            })?,
        );
    }

    if let Some(raw_replay) = &input.flake_replay_json {
        let record = kiln_fleet_core::mantle_exec::extract_flake_replay_record(raw_replay)
            .map_err(|err| map_mantle_error("flake_replay_json", err))?;
        out.insert(
            "flake_replay".to_owned(),
            serde_json::to_value(record).map_err(|err| {
                serde_json::json!({
                    "code": "fleet_mantle_encode",
                    "error": format!("failed to serialize flake_replay: {err}"),
                })
            })?,
        );
    }

    let non_claim_list: Vec<String> = non_claims.into_iter().collect();
    out.insert("non_claims".to_owned(), serde_json::json!(non_claim_list));

    Ok(serde_json::Value::Object(out))
}
