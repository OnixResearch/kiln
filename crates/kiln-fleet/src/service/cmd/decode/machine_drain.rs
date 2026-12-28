//! `kiln-fleet machine drain` and `kiln-fleet machine resume` CLI command handlers.
//!
//! Exposes staged zero-downtime host evacuation (`--evacuate [--dry-run] [--json]`)
//! backed by [`kiln_fleet_core::drain_orchestrator`], plus live `POST /v1/machines/{host}/drain`
//! and `POST /v1/machines/{host}/resume` invocation.

use kiln_fleet_core::drain_orchestrator::{
    HostDrainRequest, HostDrainStepKind, plan_host_drain, summarize_drain_plan,
};

const MAX_DRAIN_INPUT_BYTES: usize = 2 * 1024 * 1024;
const PREVIEW_SCHEMA: &str = "kiln.machine-drain-plan-preview.v1";
const REFUSAL_SCHEMA: &str = "kiln.machine-drain-refusal.v1";
const LIVE_RECEIPT_SCHEMA: &str = "kiln.machine-drain-receipt.v1";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::service::cmd) struct MachineDrainArgs {
    pub(in crate::service::cmd) host: Option<String>,
    pub(in crate::service::cmd) evacuate: bool,
    pub(in crate::service::cmd) dry_run: bool,
    pub(in crate::service::cmd) json: bool,
    pub(in crate::service::cmd) allow_pinned_stop: bool,
    pub(in crate::service::cmd) reason: Option<String>,
    pub(in crate::service::cmd) input: Option<String>,
    pub(in crate::service::cmd) request_id: Option<String>,
    pub(in crate::service::cmd) server: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::service::cmd) struct MachineResumeArgs {
    pub(in crate::service::cmd) host: String,
    pub(in crate::service::cmd) force: bool,
    pub(in crate::service::cmd) json: bool,
    pub(in crate::service::cmd) server: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::service::cmd) enum MachineCommand {
    Drain(MachineDrainArgs),
    Resume(MachineResumeArgs),
}

fn next_arg_value(
    args: &[String],
    idx: &mut usize,
    flag: &str,
) -> Result<String, super::super::args::Usage> {
    let next_idx = idx.saturating_add(1);
    let value = args
        .get(next_idx)
        .cloned()
        .ok_or_else(|| super::super::args::Usage(format!("{flag} requires a value")))?;
    *idx = next_idx;
    Ok(value)
}

fn validate_host_label(host: &str) -> Result<String, super::super::args::Usage> {
    if !crate::config::machine_label(host) {
        return Err(super::super::args::Usage(format!(
            "invalid machine name '{host}': expected lowercase ASCII label"
        )));
    }
    Ok(host.to_owned())
}

pub(in crate::service::cmd) fn parse_machine_args(
    rest: &[String],
) -> Result<MachineCommand, super::super::args::Usage> {
    let Some((sub, tail)) = rest.split_first() else {
        return Err(super::super::args::Usage(
            "machine requires subcommand 'drain' or 'resume'".into(),
        ));
    };
    match sub.as_str() {
        "drain" => parse_drain_args(tail).map(MachineCommand::Drain),
        "resume" => parse_resume_args(tail).map(MachineCommand::Resume),
        other => Err(super::super::args::Usage(format!(
            "unknown machine subcommand '{other}' (expected 'drain' or 'resume')"
        ))),
    }
}

fn parse_drain_args(args: &[String]) -> Result<MachineDrainArgs, super::super::args::Usage> {
    let mut parsed = MachineDrainArgs {
        host: None,
        evacuate: false,
        dry_run: false,
        json: false,
        allow_pinned_stop: false,
        reason: None,
        input: None,
        request_id: None,
        server: None,
    };

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--evacuate" => parsed.evacuate = true,
            "--dry-run" => parsed.dry_run = true,
            "--json" => parsed.json = true,
            "--allow-pinned-stop" => parsed.allow_pinned_stop = true,
            "--machine" => {
                let raw = next_arg_value(args, &mut idx, "--machine")?;
                parsed.host = Some(validate_host_label(&raw)?);
            }
            "--reason" => {
                let raw = next_arg_value(args, &mut idx, "--reason")?;
                if raw.trim().is_empty() {
                    return Err(super::super::args::Usage(
                        "--reason must not be empty".into(),
                    ));
                }
                parsed.reason = Some(raw);
            }
            "--input" => {
                parsed.input = Some(next_arg_value(args, &mut idx, "--input")?);
            }
            "--request-id" => {
                let raw = next_arg_value(args, &mut idx, "--request-id")?;
                if raw.trim().is_empty() {
                    return Err(super::super::args::Usage(
                        "--request-id must not be empty".into(),
                    ));
                }
                parsed.request_id = Some(raw);
            }
            "--server" => {
                parsed.server = Some(next_arg_value(args, &mut idx, "--server")?);
            }
            other if other.starts_with('-') => {
                return Err(super::super::args::Usage(format!(
                    "unknown flag '{other}' for machine drain"
                )));
            }
            positional => {
                if parsed.host.is_some() {
                    return Err(super::super::args::Usage(format!(
                        "unexpected positional argument '{positional}'"
                    )));
                }
                parsed.host = Some(validate_host_label(positional)?);
            }
        }
        idx = idx.saturating_add(1);
    }

    if parsed.host.is_none() && parsed.input.is_none() {
        return Err(super::super::args::Usage(
            "machine drain requires <host> (or --input PATH)".into(),
        ));
    }
    Ok(parsed)
}

fn parse_resume_args(args: &[String]) -> Result<MachineResumeArgs, super::super::args::Usage> {
    let mut host: Option<String> = None;
    let mut force = false;
    let mut json = false;
    let mut server: Option<String> = None;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--force" => force = true,
            "--json" => json = true,
            "--machine" => {
                let raw = next_arg_value(args, &mut idx, "--machine")?;
                host = Some(validate_host_label(&raw)?);
            }
            "--server" => {
                server = Some(next_arg_value(args, &mut idx, "--server")?);
            }
            other if other.starts_with('-') => {
                return Err(super::super::args::Usage(format!(
                    "unknown flag '{other}' for machine resume"
                )));
            }
            positional => {
                if host.is_some() {
                    return Err(super::super::args::Usage(format!(
                        "unexpected positional argument '{positional}'"
                    )));
                }
                host = Some(validate_host_label(positional)?);
            }
        }
        idx = idx.saturating_add(1);
    }

    let host =
        host.ok_or_else(|| super::super::args::Usage("machine resume requires <host>".into()))?;
    Ok(MachineResumeArgs {
        host,
        force,
        json,
        server,
    })
}

/// Evaluate a deterministic [`HostDrainRequest`] JSON document through
/// [`kiln_fleet_core::drain_orchestrator::plan_host_drain`].
// r[impl cairn.developer_experience.orchestrate_zero_downtime_host_drain.cli]
// r[impl cairn.developer_experience.orchestrate_zero_downtime_host_drain.cli.use]
pub(in crate::service::cmd) fn evaluate_machine_drain_input(
    raw_json: &str,
    args: &MachineDrainArgs,
) -> Result<serde_json::Value, serde_json::Value> {
    let mut request: HostDrainRequest = serde_json::from_str(raw_json).map_err(|error| {
        serde_json::json!({
            "schema": REFUSAL_SCHEMA,
            "code": "host_drain_input_json",
            "field": "input",
            "message": format!("invalid HostDrainRequest JSON: {error}"),
        })
    })?;

    if let Some(ref host) = args.host {
        request.host.clone_from(host);
    }
    if let Some(ref reason) = args.reason {
        request.reason.clone_from(reason);
    }
    if args.allow_pinned_stop {
        request.allow_pinned_stop = true;
    }

    match plan_host_drain(&request) {
        Ok(plan) => {
            let summary = summarize_drain_plan(&plan);
            Ok(serde_json::json!({
                "schema": summary.schema,
                "mode": if args.dry_run { "dry_run" } else { "plan" },
                "evacuate": args.evacuate,
                "allow_pinned_stop": request.allow_pinned_stop,
                "summary": summary,
            }))
        }
        Err(diag) => Err(serde_json::json!({
            "schema": REFUSAL_SCHEMA,
            "code": diag.code,
            "field": diag.field,
            "message": diag.message,
        })),
    }
}

/// Build a deterministic dry-run preview receipt when no `--input` snapshot is supplied.
#[must_use]
pub(in crate::service::cmd) fn build_drain_preview_receipt(
    host: &str,
    args: &MachineDrainArgs,
) -> serde_json::Value {
    let stages: Vec<&str> = if args.evacuate {
        HostDrainStepKind::EVACUATION_ORDERED
            .into_iter()
            .map(HostDrainStepKind::as_str)
            .collect()
    } else {
        vec![HostDrainStepKind::CordonHost.as_str()]
    };
    let reason = args
        .reason
        .clone()
        .unwrap_or_else(|| format!("kiln machine drain {host}"));
    serde_json::json!({
        "schema": PREVIEW_SCHEMA,
        "host": host,
        "evacuate": args.evacuate,
        "dry_run": true,
        "allow_pinned_stop": args.allow_pinned_stop,
        "reason": reason,
        "cordon_endpoint": format!("/v1/machines/{host}/drain"),
        "ordered_stages": stages,
        "verification_gate": if args.evacuate {
            Some(format!("kiln doctor host {host} --json"))
        } else {
            None
        },
    })
}

fn read_bounded_input_file(path: &str) -> Result<String, serde_json::Value> {
    let metadata = std::fs::symlink_metadata(path).map_err(|error| {
        serde_json::json!({
            "schema": REFUSAL_SCHEMA,
            "code": "host_drain_input_io",
            "field": "input",
            "message": format!("failed to stat '{path}': {error}"),
        })
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(serde_json::json!({
            "schema": REFUSAL_SCHEMA,
            "code": "host_drain_input_io",
            "field": "input",
            "message": format!("refusing symlink or non-regular file '{path}'"),
        }));
    }
    let limit = u64::try_from(MAX_DRAIN_INPUT_BYTES).unwrap_or(u64::MAX);
    let file = std::fs::File::open(path).map_err(|error| {
        serde_json::json!({
            "schema": REFUSAL_SCHEMA,
            "code": "host_drain_input_io",
            "field": "input",
            "message": format!("failed to open '{path}': {error}"),
        })
    })?;
    let mut raw = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(file, limit.saturating_add(1)),
        &mut raw,
    )
    .map_err(|error| {
        serde_json::json!({
            "schema": REFUSAL_SCHEMA,
            "code": "host_drain_input_io",
            "field": "input",
            "message": format!("failed to read '{path}': {error}"),
        })
    })?;
    if raw.len() > MAX_DRAIN_INPUT_BYTES {
        return Err(serde_json::json!({
            "schema": REFUSAL_SCHEMA,
            "code": "host_drain_input_oversized",
            "field": "input",
            "message": format!("input '{path}' exceeds {MAX_DRAIN_INPUT_BYTES} bytes"),
        }));
    }
    String::from_utf8(raw).map_err(|error| {
        serde_json::json!({
            "schema": REFUSAL_SCHEMA,
            "code": "host_drain_input_utf8",
            "field": "input",
            "message": format!("input '{path}' is not valid UTF-8: {error}"),
        })
    })
}

fn render_human_drain(value: &serde_json::Value) -> String {
    let host = value
        .pointer("/summary/host")
        .or_else(|| value.get("host"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let dry_run = value
        .get("dry_run")
        .and_then(serde_json::Value::as_bool)
        .or_else(|| {
            value
                .get("mode")
                .and_then(serde_json::Value::as_str)
                .map(|m| m == "dry_run")
        })
        .unwrap_or(false);
    let evacuate = value
        .get("evacuate")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let stages = value
        .pointer("/summary/ordered_stages")
        .or_else(|| value.get("ordered_stages"))
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(" -> ")
        })
        .unwrap_or_default();
    format!("machine drain host={host} evacuate={evacuate} dry_run={dry_run} stages=[{stages}]")
}

pub(in crate::service::cmd) fn handle_machine(
    rest: &[String],
) -> Result<i32, super::super::args::Usage> {
    match parse_machine_args(rest)? {
        MachineCommand::Drain(args) => run_machine_drain(&args),
        MachineCommand::Resume(args) => run_machine_resume(&args),
    }
}

fn run_machine_drain(args: &MachineDrainArgs) -> Result<i32, super::super::args::Usage> {
    if let Some(ref input_path) = args.input {
        let raw = match read_bounded_input_file(input_path) {
            Ok(text) => text,
            Err(refusal) => return Ok(super::super::transport::refused(&refusal)),
        };
        return match evaluate_machine_drain_input(&raw, args) {
            Ok(receipt) => {
                if args.json {
                    println!("{receipt}");
                } else {
                    println!("{}", render_human_drain(&receipt));
                }
                Ok(super::super::EXIT_OK)
            }
            Err(refusal) => Ok(super::super::transport::refused(&refusal)),
        };
    }

    let host = args
        .host
        .as_deref()
        .ok_or_else(|| super::super::args::Usage("machine drain requires <host>".into()))?;

    if args.dry_run {
        let preview = build_drain_preview_receipt(host, args);
        if args.json {
            println!("{preview}");
        } else {
            println!("{}", render_human_drain(&preview));
        }
        return Ok(super::super::EXIT_OK);
    }

    let client = super::super::transport::resolve_client(args.server.as_deref())?;
    let mut body = serde_json::json!({
        "draining": true,
        "reason": args
            .reason
            .clone()
            .unwrap_or_else(|| format!("kiln machine drain {host}")),
    });
    if let (Some(request_id), Some(object)) = (&args.request_id, body.as_object_mut()) {
        object.insert("request_id".into(), serde_json::json!(request_id));
    }

    let path = format!("/v1/machines/{host}/drain");
    match client.request("POST", &path, Some(&body)) {
        Ok((status, value)) if (200..300).contains(&status) => {
            let stages: Vec<&str> = if args.evacuate {
                HostDrainStepKind::EVACUATION_ORDERED
                    .into_iter()
                    .map(HostDrainStepKind::as_str)
                    .collect()
            } else {
                vec![HostDrainStepKind::CordonHost.as_str()]
            };
            let receipt = serde_json::json!({
                "schema": LIVE_RECEIPT_SCHEMA,
                "host": host,
                "evacuate": args.evacuate,
                "dry_run": false,
                "allow_pinned_stop": args.allow_pinned_stop,
                "cordon_response": value,
                "ordered_stages": stages,
            });
            if args.json {
                println!("{receipt}");
            } else {
                println!("{}", render_human_drain(&receipt));
            }
            Ok(super::super::EXIT_OK)
        }
        Ok((status, value)) => Ok(super::super::transport::refused(&serde_json::json!({
            "schema": REFUSAL_SCHEMA,
            "code": "host_drain_server_refused",
            "status": status,
            "response": value,
        }))),
        Err(error) => Ok(super::super::transport::refused(&serde_json::json!({
            "schema": REFUSAL_SCHEMA,
            "code": "host_drain_transport",
            "message": error,
        }))),
    }
}

fn run_machine_resume(args: &MachineResumeArgs) -> Result<i32, super::super::args::Usage> {
    let body = if args.force {
        serde_json::json!({ "force": true })
    } else {
        serde_json::json!({})
    };
    let path = format!("/v1/machines/{}/resume", args.host);
    super::super::transport::call_with_server(args.server.as_deref(), "POST", path, Some(body))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use kiln_fleet_core::drain_orchestrator::{
        DrainPeer, DrainPolicyBounds, PinnedWorkload, RaftGroupView, RaftVoterView,
    };
    use kiln_fleet_core::scheduling::FleetDisruptionBudget;

    use super::*;

    fn sample_request() -> HostDrainRequest {
        HostDrainRequest {
            host: String::from("aspen1"),
            reason: String::from("kernel-upgrade"),
            now_ms: 100_000,
            bounds: DrainPolicyBounds::default(),
            raft_groups: vec![RaftGroupView {
                group_name: String::from("kiln-fleet"),
                voters: vec![
                    RaftVoterView {
                        host: String::from("aspen1"),
                        healthy: true,
                        eligible_leader: true,
                        lag_entries: 0,
                    },
                    RaftVoterView {
                        host: String::from("aspen2"),
                        healthy: true,
                        eligible_leader: true,
                        lag_entries: 1,
                    },
                    RaftVoterView {
                        host: String::from("aspen3"),
                        healthy: true,
                        eligible_leader: true,
                        lag_entries: 0,
                    },
                ],
                current_leader: Some(String::from("aspen1")),
                preferred_leader: None,
            }],
            disruption_budgets: vec![FleetDisruptionBudget {
                name: String::from("aspen-quorum"),
                hosts: vec![
                    String::from("aspen1"),
                    String::from("aspen2"),
                    String::from("aspen3"),
                ],
                max_unavailable: 1,
            }],
            already_unavailable_hosts: BTreeSet::new(),
            queued_reservations: 0,
            movable_guests: Vec::new(),
            pinned_workloads: Vec::new(),
            bare_metal_agents: Vec::new(),
            peers: vec![DrainPeer {
                host: String::from("aspen2"),
                healthy: true,
                draining: false,
                accepts_agents: true,
                disk_ready: true,
                free_guest_slots: 2,
                supported_guest_profiles: Vec::new(),
            }],
            allow_pinned_stop: false,
        }
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_owned()).collect()
    }

    // r[verify cairn.developer_experience.orchestrate_zero_downtime_host_drain.cli.use]
    #[test]
    fn parse_machine_drain_evacuate_dry_run_json_and_preview() {
        let cmd = parse_machine_args(&s(&[
            "drain",
            "aspen1",
            "--evacuate",
            "--dry-run",
            "--json",
            "--reason",
            "pre-deploy",
        ]))
        .unwrap_or_else(|e| panic!("unexpected usage error: {}", e.0));
        let MachineCommand::Drain(args) = cmd else {
            panic!("expected Drain command");
        };
        assert_eq!(args.host.as_deref(), Some("aspen1"));
        assert!(args.evacuate);
        assert!(args.dry_run);
        assert!(args.json);

        let preview = build_drain_preview_receipt("aspen1", &args);
        assert_eq!(preview["schema"], PREVIEW_SCHEMA);
        assert_eq!(preview["dry_run"], true);
        assert_eq!(preview["evacuate"], true);
        assert_eq!(
            preview["ordered_stages"],
            serde_json::json!([
                "cordon_host",
                "transfer_raft_leader",
                "drain_reservations",
                "evacuate_guests",
                "migrate_agents",
                "verify_evacuation"
            ])
        );
    }

    #[test]
    fn parse_machine_drain_rejects_invalid_host_and_unknown_flags() {
        let bad_host = parse_machine_args(&s(&["drain", "UPPER_BAD", "--evacuate"]));
        assert!(bad_host.is_err());

        let bad_flag = parse_machine_args(&s(&["drain", "aspen1", "--bogus"]));
        assert!(bad_flag.is_err());
    }

    #[test]
    fn evaluate_machine_drain_input_admits_clean_plan_and_refuses_pinned_or_quorum_loss() {
        let req = sample_request();
        let raw = serde_json::to_string(&req).unwrap_or_else(|e| panic!("{e}"));
        let args = MachineDrainArgs {
            host: None,
            evacuate: true,
            dry_run: true,
            json: true,
            allow_pinned_stop: false,
            reason: None,
            input: None,
            request_id: None,
            server: None,
        };
        let ok = evaluate_machine_drain_input(&raw, &args)
            .unwrap_or_else(|e| panic!("expected ok: {e}"));
        assert_eq!(ok["mode"], "dry_run");
        assert_eq!(ok["summary"]["raft_transfer_count"], 1);
        assert_eq!(
            ok["summary"]["raft_transfers"][0]["target_leader"],
            "aspen3"
        );

        // Hardware-pinned workload refused unless --allow-pinned-stop is passed.
        let mut pinned_req = sample_request();
        let wid = kiln_types::ContentId::from_blake3_hex("a".repeat(64))
            .unwrap_or_else(|e| panic!("{e:?}"));
        pinned_req.pinned_workloads.push(PinnedWorkload {
            workload_id: wid,
            label: String::from("tt-p150"),
            accelerator: String::from("tenstorrent-p150x2"),
        });
        let pinned_raw = serde_json::to_string(&pinned_req).unwrap_or_else(|e| panic!("{e}"));
        let refused = evaluate_machine_drain_input(&pinned_raw, &args)
            .err()
            .unwrap_or_else(|| panic!("expected pinned refusal"));
        assert_eq!(refused["code"], "host_drain_pinned_workload");

        let mut allow_args = args;
        allow_args.allow_pinned_stop = true;
        let admitted = evaluate_machine_drain_input(&pinned_raw, &allow_args)
            .unwrap_or_else(|e| panic!("expected admitted with allow_pinned_stop: {e}"));
        assert_eq!(admitted["summary"]["pinned_stop_count"], 1);
    }
}
