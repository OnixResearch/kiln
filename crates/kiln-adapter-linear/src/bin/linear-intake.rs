//! Swappable Linear issue intake CLI (`kiln-linear-intake`).
//!
//! Subcommands:
//! - `policy-check --enrollment <path> --policy <path>`
//! - `admit --database <sqlite> --enrollment <path> --policy <path> --snapshot <json> --sequence <u64>`
//! - `poll --database <sqlite> --enrollment <path> --policy <path> --secret-file <path> [--endpoint <url>] [--max-pages <n>] [--timeout-ms <ms>] [--sequence <u64>]`

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use kiln_adapter_linear::DEFAULT_LINEAR_ENDPOINT;
use kiln_adapter_linear::http::{DEFAULT_CLIENT_TIMEOUT_MS, LinearGraphQlClient};
use kiln_adapter_linear::intake::{
    MAX_POLL_PAGES, admit_linear_into_implementer, admit_linear_snapshot,
    poll_tracker_into_implementer,
};
use kiln_adapter_linear::policy::{LinearIntakePolicy, check_linear_policy};
use kiln_adapter_linear::secret::ResolvedSecret;
use kiln_core::implementation::Enrollment;
use kiln_implementer::Implementer;

const EXIT_ERROR: i32 = 2;

fn main() {
    if run().is_err() {
        std::process::exit(EXIT_ERROR);
    }
}

fn run() -> Result<(), ()> {
    let mut args = std::env::args().skip(1);
    let Some(subcommand) = args.next() else {
        return fail(
            "usage: kiln-linear-intake <policy-check|admit|poll> --enrollment PATH --policy PATH ...",
        );
    };
    let flags = match parse_flags(args.collect()) {
        Ok(flags) => flags,
        Err(error) => return fail(&error),
    };
    match subcommand.as_str() {
        "policy-check" => cmd_policy_check(&flags),
        "admit" => cmd_admit(&flags),
        "poll" => cmd_poll(&flags),
        _ => fail("unknown subcommand (expected policy-check, admit, or poll)"),
    }
}

fn cmd_policy_check(flags: &BTreeMap<String, String>) -> Result<(), ()> {
    let result = (|| -> Result<String, String> {
        reject_unknown_flags(flags, &["--enrollment", "--policy"])?;
        let enrollment: Enrollment = read_json(&required_path(flags, "--enrollment")?)?;
        let policy: LinearIntakePolicy = read_json(&required_path(flags, "--policy")?)?;
        let check =
            check_linear_policy(&policy, &enrollment).map_err(|error| format!("{error:?}"))?;
        serde_json::to_string(&check).map_err(|_| "policy check encoding failed".to_owned())
    })();
    match result {
        Ok(json) => {
            println!("{json}");
            Ok(())
        }
        Err(error) => fail(&error),
    }
}

fn cmd_admit(flags: &BTreeMap<String, String>) -> Result<(), ()> {
    let result = (|| -> Result<String, String> {
        reject_unknown_flags(
            flags,
            &[
                "--database",
                "--enrollment",
                "--policy",
                "--snapshot",
                "--sequence",
            ],
        )?;
        let database = required_path(flags, "--database")?;
        let enrollment: Enrollment = read_json(&required_path(flags, "--enrollment")?)?;
        let policy: LinearIntakePolicy = read_json(&required_path(flags, "--policy")?)?;
        let snapshot_path = required_path(flags, "--snapshot")?;
        let sequence = required_u64(flags, "--sequence")?;
        let snapshot_bytes = std::fs::read(&snapshot_path)
            .map_err(|_| format!("{} is unreadable", snapshot_path.display()))?;
        let admission = admit_linear_snapshot(&policy, sequence, &snapshot_bytes)
            .map_err(|error| format!("{error:?}"))?;
        let mut implementer = Implementer::open(&database, enrollment)?;
        let summary = admit_linear_into_implementer(&admission.admissions, &mut implementer)
            .map_err(|error| format!("{error:?}"))?;
        serde_json::to_string(&summary).map_err(|_| "admission summary encoding failed".to_owned())
    })();
    match result {
        Ok(json) => {
            println!("{json}");
            Ok(())
        }
        Err(error) => fail(&error),
    }
}

fn cmd_poll(flags: &BTreeMap<String, String>) -> Result<(), ()> {
    let result = (|| -> Result<String, String> {
        reject_unknown_flags(
            flags,
            &[
                "--database",
                "--enrollment",
                "--policy",
                "--secret-file",
                "--endpoint",
                "--max-pages",
                "--timeout-ms",
                "--sequence",
            ],
        )?;
        let database = required_path(flags, "--database")?;
        let enrollment: Enrollment = read_json(&required_path(flags, "--enrollment")?)?;
        let policy: LinearIntakePolicy = read_json(&required_path(flags, "--policy")?)?;
        let secret_file = required_path(flags, "--secret-file")?;
        let endpoint = flags
            .get("--endpoint")
            .map_or(DEFAULT_LINEAR_ENDPOINT, String::as_str);
        let max_pages = match flags.get("--max-pages") {
            Some(raw) => raw
                .parse::<u32>()
                .map_err(|_| "--max-pages must be a positive integer".to_owned())?,
            None => MAX_POLL_PAGES,
        };
        let timeout_ms = match flags.get("--timeout-ms") {
            Some(raw) => raw
                .parse::<u64>()
                .map_err(|_| "--timeout-ms must be a positive integer".to_owned())?,
            None => DEFAULT_CLIENT_TIMEOUT_MS,
        };
        let sequence = match flags.get("--sequence") {
            Some(raw) => Some(
                raw.parse::<u64>()
                    .map_err(|_| "--sequence must be a non-negative integer".to_owned())?,
            ),
            None => None,
        };
        let secret =
            ResolvedSecret::load_from_file(&secret_file).map_err(|error| format!("{error:?}"))?;
        let mut client = LinearGraphQlClient::new(secret, endpoint, timeout_ms)
            .map_err(|error| format!("{error:?}"))?;
        let mut implementer = Implementer::open(&database, enrollment)?;
        let summary = poll_tracker_into_implementer(
            &policy,
            &mut client,
            max_pages,
            sequence,
            &mut implementer,
        )
        .map_err(|error| format!("{error:?}"))?;
        serde_json::to_string(&summary).map_err(|_| "poll summary encoding failed".to_owned())
    })();
    match result {
        Ok(json) => {
            println!("{json}");
            Ok(())
        }
        Err(error) => fail(&error),
    }
}

fn parse_flags(values: Vec<String>) -> Result<BTreeMap<String, String>, String> {
    let mut flags = BTreeMap::new();
    let mut iter = values.into_iter();
    while let Some(flag) = iter.next() {
        if !flag.starts_with("--") {
            return Err(format!("unexpected positional argument {flag}"));
        }
        let value = iter
            .next()
            .ok_or_else(|| format!("{flag} requires a value"))?;
        if flags.insert(flag.clone(), value).is_some() {
            return Err(format!("{flag} is repeated"));
        }
    }
    Ok(flags)
}

fn reject_unknown_flags(flags: &BTreeMap<String, String>, allowed: &[&str]) -> Result<(), String> {
    for key in flags.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unsupported flag {key}"));
        }
    }
    Ok(())
}

fn required_path(flags: &BTreeMap<String, String>, key: &str) -> Result<PathBuf, String> {
    let value = flags.get(key).ok_or_else(|| format!("{key} is required"))?;
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err(format!("{key} must be an absolute path"));
    }
    Ok(path)
}

fn required_u64(flags: &BTreeMap<String, String>, key: &str) -> Result<u64, String> {
    let value = flags.get(key).ok_or_else(|| format!("{key} is required"))?;
    value
        .parse::<u64>()
        .map_err(|_| format!("{key} must be a non-negative integer"))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let bytes = std::fs::read(path).map_err(|_| format!("{} is unreadable", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|_| format!("{} is not valid JSON", path.display()))
}

fn fail(message: &str) -> Result<(), ()> {
    eprintln!("kiln-linear-intake: {message}");
    Err(())
}
