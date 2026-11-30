//! Admit one Cairn implementation-ready snapshot into the durable ledger,
//! or compact redundant historical entries in an existing ledger.

use std::collections::BTreeMap;
use std::path::PathBuf;

use kiln_adapter_cairn::implementation::{CairnImplementationPolicy, admit_cairn_snapshot};
use kiln_core::implementation::Enrollment;
use kiln_implementer::Implementer;

// r[impl kiln.implementation.contract]
fn main() {
    if run().is_err() {
        std::process::exit(2);
    }
}

struct ParsedArgs {
    compact: bool,
    flags: BTreeMap<String, String>,
}

fn run() -> Result<(), ()> {
    let parsed = match parse_flags(std::env::args().skip(1).collect()) {
        Ok(parsed) => parsed,
        Err(error) => return fail(&error),
    };
    let database = match required_path(&parsed.flags, "--database") {
        Ok(path) => path,
        Err(error) => return fail(&error),
    };
    let enrollment_file = match required_path(&parsed.flags, "--enrollment") {
        Ok(path) => path,
        Err(error) => return fail(&error),
    };
    let enrollment: Enrollment = match read_json(&enrollment_file) {
        Ok(enrollment) => enrollment,
        Err(error) => return fail(&error),
    };

    if parsed.compact {
        for forbidden in ["--snapshot", "--policy", "--sequence"] {
            if parsed.flags.contains_key(forbidden) {
                return fail(&format!("{forbidden} cannot be combined with --compact"));
            }
        }
        let mut implementer = match Implementer::open(&database, enrollment) {
            Ok(implementer) => implementer,
            Err(error) => return fail(&error),
        };
        let report = match implementer.compact_work_ledger() {
            Ok(report) => report,
            Err(error) => return fail(&error),
        };
        println!(
            "{{\"mode\":\"compact\",\"before_superseded\":{},\"after_superseded\":{},\"removed\":{},\"vacuumed\":{}}}",
            report.before_superseded, report.after_superseded, report.removed, report.vacuumed
        );
        return Ok(());
    }

    let snapshot_file = match required_path(&parsed.flags, "--snapshot") {
        Ok(path) => path,
        Err(error) => return fail(&error),
    };
    let policy_file = match required_path(&parsed.flags, "--policy") {
        Ok(path) => path,
        Err(error) => return fail(&error),
    };
    let sequence = match parsed.flags.get("--sequence") {
        Some(value) => match value.parse::<u64>() {
            Ok(sequence) => sequence,
            Err(_) => return fail("--sequence must be a non-negative integer"),
        },
        None => return fail("--sequence is required"),
    };
    let policy: CairnImplementationPolicy = match read_json(&policy_file) {
        Ok(policy) => policy,
        Err(error) => return fail(&error),
    };
    let snapshot = match std::fs::read(&snapshot_file) {
        Ok(bytes) => bytes,
        Err(_) => return fail("snapshot file is unreadable"),
    };
    let admission = match admit_cairn_snapshot(&policy, sequence, &snapshot) {
        Ok(admission) => admission,
        Err(error) => return fail(&format!("{error:?}")),
    };
    let now_ms = match current_unix_ms() {
        Ok(now_ms) => now_ms,
        Err(error) => return fail(&error),
    };
    let mut implementer = match Implementer::open(&database, enrollment) {
        Ok(implementer) => implementer,
        Err(error) => return fail(&error),
    };
    let report = match implementer.admit_cairn_snapshot_batch(
        &policy.repository,
        &admission.outcome,
        true,
        &admission.works,
        now_ms,
    ) {
        Ok(report) => report,
        Err(error) => return fail(&error),
    };
    if report.compacted_removed > 0 {
        println!(
            "{{\"outcome\":\"{}\",\"selected\":{},\"admitted\":{},\"duplicate\":{},\"superseded\":{},\"retired\":{},\"compacted\":{}}}",
            admission.outcome,
            admission.works.len(),
            report.admitted,
            report.duplicate,
            report.superseded,
            report.retired,
            report.compacted_removed,
        );
    } else {
        println!(
            "{{\"outcome\":\"{}\",\"selected\":{},\"admitted\":{},\"duplicate\":{},\"superseded\":{},\"retired\":{}}}",
            admission.outcome,
            admission.works.len(),
            report.admitted,
            report.duplicate,
            report.superseded,
            report.retired,
        );
    }
    Ok(())
}

fn current_unix_ms() -> Result<u64, String> {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_millis();
    u64::try_from(millis).map_err(|error| error.to_string())
}

fn parse_flags(values: Vec<String>) -> Result<ParsedArgs, String> {
    let mut compact = false;
    let mut flags = BTreeMap::new();
    let mut values = values.into_iter();
    while let Some(flag) = values.next() {
        if !flag.starts_with("--") {
            return Err(format!("unexpected argument {flag}"));
        }
        if flag == "--compact" {
            if compact {
                return Err("--compact is repeated".to_string());
            }
            compact = true;
            continue;
        }
        let value = values
            .next()
            .ok_or_else(|| format!("{flag} requires a value"))?;
        if flags.insert(flag.clone(), value).is_some() {
            return Err(format!("{flag} is repeated"));
        }
    }
    Ok(ParsedArgs { compact, flags })
}

fn required_path(flags: &BTreeMap<String, String>, key: &str) -> Result<PathBuf, String> {
    let value = flags.get(key).ok_or_else(|| format!("{key} is required"))?;
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err(format!("{key} must be absolute"));
    }
    Ok(path)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Result<T, String> {
    let bytes = std::fs::read(path).map_err(|_| format!("{} is unreadable", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|_| format!("{} is not valid JSON", path.display()))
}

fn fail(message: &str) -> Result<(), ()> {
    eprintln!("kiln-cairn-intake: {message}");
    Err(())
}
