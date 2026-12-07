//! ChaosControl deterministic simulation guest & offline campaign runner for Kiln.
//!
//! Dual-mode entrypoint:
//! - **KVM VMM Guest Mode** (`std::process::id() == 1` or `is_in_vm()`):
//!   calls `chaoscontrol_sdk::runtime::guest_init()`, signals `setup_complete`,
//!   and runs a continuous deterministic loop driven by ChaosControl's guided
//!   randomness (`random_choice_index` / `get_random`), checking all Kiln fleet,
//!   workflow lifecycle, and OSC 7501/7577/Rex protocol invariants on every round.
//! - **Offline Campaign CLI Mode**:
//!   `kiln-chaos-guest --campaign [--seeds N] [--steps M] [--base-seed U64] [--emit-evidence PATH]`
//!   An explicit `--campaign` takes precedence over `is_in_vm()` / PID 1.
//! - **Diagnostics** (always terminate, never enter the guest loop):
//!   `--negative-fault-check` injects a stale fencing token and a corrupted replay
//!   digest and must exit non-zero with `verdict: "FAIL"`; `--kvm-preflight`
//!   prints `/dev/kvm`, `is_in_vm()`, vCPU and guest readiness as JSON (exit 0).

use std::path::PathBuf;
use std::process::ExitCode;

use chaoscontrol_sdk::prelude::*;
use kiln_chaos_guest::run_mode::RunMode;
use serde_json::json;

const DEFAULT_CAMPAIGN_SEEDS: usize = 32;
const DEFAULT_CAMPAIGN_STEPS: usize = 120;
const DEFAULT_BASE_SEED: u64 = 0x4B49_4C4E_2026_0001;

fn run_kvm_pid1_guest() -> ! {
    guest_init();
    setup_complete(&json!({
        "program": "kiln-chaos-guest",
        "vcpus": kiln_chaos_guest::REQUIRED_VCPUS,
        "domains": [
            "fleet",
            "workflow",
            "terminal_protocols",
            "implementer_wal",
            "speculative_train",
            "merge_train",
            "jobrunner"
        ],
    }));

    let mut oracle = kiln_chaos_guest::AssertionOracle::new();
    let mut vm_entropy = kiln_chaos_guest::VmGuidedEntropy;
    let mut iteration: u64 = 0;

    loop {
        let guided_seed = chaoscontrol_sdk::random::get_random() ^ iteration.wrapping_mul(0x9E37_79B9);
        let step_bucket = chaoscontrol_sdk::random::random_choice_index(3);
        let steps = match step_bucket {
            0 => 32,
            1 => 64,
            _ => 96,
        };

        let report =
            kiln_chaos_guest::execute_with_entropy(guided_seed, steps, &mut vm_entropy, &mut oracle);
        chaoscontrol_sdk::lifecycle::send_event(
            "kiln_chaos_round",
            &json!({
                "iteration": iteration,
                "seed": report.seed,
                "fleet_steps": report.fleet_steps,
                "workflow_steps": report.workflow_steps,
                "protocol_rounds": report.protocol_rounds,
                "implementer_wal_steps": report.implementer_wal_steps,
                "speculative_train_steps": report.speculative_train_steps,
                "merge_train_steps": report.merge_train_steps,
                "jobrunner_steps": report.jobrunner_steps,
                "replay_exact": report.replay_exact,
            }),
        );
        iteration = iteration.saturating_add(1);
    }
}

struct CliArgs {
    seeds: usize,
    steps: usize,
    base_seed: u64,
    emit_evidence: Option<PathBuf>,
}

fn parse_cli_args() -> Result<CliArgs, String> {
    let mut seeds = DEFAULT_CAMPAIGN_SEEDS;
    let mut steps = DEFAULT_CAMPAIGN_STEPS;
    let mut base_seed = DEFAULT_BASE_SEED;
    let mut emit_evidence: Option<PathBuf> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--campaign" => {}
            "--seeds" => {
                let raw = args.next().ok_or_else(|| "--seeds requires a value".to_owned())?;
                seeds = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --seeds value: {raw}"))?;
            }
            "--steps" => {
                let raw = args.next().ok_or_else(|| "--steps requires a value".to_owned())?;
                steps = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --steps value: {raw}"))?;
            }
            "--base-seed" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--base-seed requires a value".to_owned())?;
                base_seed = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --base-seed value: {raw}"))?;
            }
            "--emit-evidence" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--emit-evidence requires a path".to_owned())?;
                emit_evidence = Some(PathBuf::from(raw));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(CliArgs {
        seeds,
        steps,
        base_seed,
        emit_evidence,
    })
}

fn render_json<T: serde::Serialize>(value: &T) -> Result<String, ExitCode> {
    serde_json::to_string_pretty(value).map_err(|error| {
        eprintln!("error: failed to serialize report: {error}");
        ExitCode::FAILURE
    })
}

/// `--kvm-preflight`: always terminates; exit 0 means the diagnostic ran, the
/// JSON carries the readiness verdict.
fn run_kvm_preflight(in_vm: bool, pid1: bool) -> ExitCode {
    match render_json(&kiln_chaos_guest::kvm_preflight::probe(in_vm, pid1)) {
        Ok(rendered) => {
            println!("{rendered}");
            ExitCode::SUCCESS
        }
        Err(code) => code,
    }
}

/// `--negative-fault-check`: deliberate violations must produce a `FAIL`
/// verdict and a non-zero exit. A `PASS` would mean the gate is broken (exit 2).
fn run_negative_fault_check() -> ExitCode {
    let receipt = kiln_chaos_guest::negative_fault::run_negative_fault_check();
    let rendered = match render_json(&receipt) {
        Ok(rendered) => rendered,
        Err(code) => return code,
    };
    println!("{rendered}");
    if kiln_chaos_guest::negative_fault::fails_closed_as_expected(&receipt) {
        eprintln!("negative fault check: injected violations failed closed (verdict FAIL)");
        ExitCode::FAILURE
    } else {
        eprintln!("error: injected violations were NOT detected; the gate does not fail closed");
        ExitCode::from(2)
    }
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let pid1 = std::process::id() == 1;
    let in_vm = is_in_vm();
    match kiln_chaos_guest::run_mode::select_run_mode(&raw_args, pid1, in_vm) {
        Ok(RunMode::KvmGuest) => run_kvm_pid1_guest(),
        Ok(RunMode::KvmPreflight) => return run_kvm_preflight(in_vm, pid1),
        Ok(RunMode::NegativeFaultCheck) => return run_negative_fault_check(),
        Ok(RunMode::Campaign) => {}
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    }

    let args = match parse_cli_args() {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };

    chaoscontrol_init();
    let receipt = kiln_chaos_guest::run_offline_campaign(args.seeds, args.steps, args.base_seed);
    let rendered = match serde_json::to_string_pretty(&receipt) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("error: failed to serialize evidence receipt: {error}");
            return ExitCode::FAILURE;
        }
    };

    if let Some(ref path) = args.emit_evidence {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            eprintln!("error: cannot create directory {}: {error}", parent.display());
            return ExitCode::FAILURE;
        }
        if let Err(error) = std::fs::write(path, format!("{rendered}\n")) {
            eprintln!("error: cannot write evidence {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    }

    println!("{rendered}");
    if receipt.verdict == "PASS" {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
