//! Swappable Linear issue intake CLI (`kiln-linear-intake`).
//!
//! Subcommands:
//! - `policy-check --enrollment <path> --policy <path>`
//! - `admit --database <sqlite> --enrollment <path> --policy <path> --snapshot <json> --sequence <u64>`
//! - `poll --database <sqlite> --enrollment <path> --policy <path> --secret-file <path> [--endpoint <url>] [--max-pages <n>] [--timeout-ms <ms>] [--sequence <u64>]`

const EXIT_ERROR: i32 = 2;

#[allow(
    unknown_lints,
    ambient_env,
    reason = "the binary composition root captures argv once before pure argument admission"
)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if run(args).is_err() {
        std::process::exit(EXIT_ERROR);
    }
}

fn run(args: Vec<String>) -> Result<(), ()> {
    let mut iter = args.into_iter();
    let Some(subcommand) = iter.next() else {
        return fail(
            "usage: kiln-linear-intake <policy-check|admit|poll> --enrollment PATH --policy PATH ...",
        );
    };
    let flags = match parse_flags(iter.collect()) {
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

fn cmd_policy_check(flags: &std::collections::BTreeMap<String, String>) -> Result<(), ()> {
    let result = (|| -> Result<String, String> {
        reject_unknown_flags(flags, &["--enrollment", "--policy"])?;
        let enrollment: kiln_core::implementation::Enrollment =
            read_json(&required_path(flags, "--enrollment")?)?;
        let policy: kiln_adapter_linear::policy::LinearIntakePolicy =
            read_json(&required_path(flags, "--policy")?)?;
        let check = kiln_adapter_linear::policy::check_linear_policy(&policy, &enrollment)
            .map_err(|error| format!("{error:?}"))?;
        serde_json::to_string(&check).map_err(|_| "policy check encoding failed".to_owned())
    })();
    emit_or_fail(result)
}

fn cmd_admit(flags: &std::collections::BTreeMap<String, String>) -> Result<(), ()> {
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
        let enrollment: kiln_core::implementation::Enrollment =
            read_json(&required_path(flags, "--enrollment")?)?;
        let policy: kiln_adapter_linear::policy::LinearIntakePolicy =
            read_json(&required_path(flags, "--policy")?)?;
        let snapshot_path = required_path(flags, "--snapshot")?;
        let sequence = required_u64(flags, "--sequence")?;
        let snapshot_bytes = std::fs::read(&snapshot_path)
            .map_err(|_| format!("{} is unreadable", snapshot_path.display()))?;
        let admission =
            kiln_adapter_linear::intake::admit_linear_snapshot(&policy, sequence, &snapshot_bytes)
                .map_err(|error| format!("{error:?}"))?;
        let mut implementer = kiln_implementer::Implementer::open(&database, enrollment)?;
        let summary = kiln_adapter_linear::intake::admit_linear_into_implementer(
            &admission.admissions,
            &mut implementer,
        )
        .map_err(|error| format!("{error:?}"))?;
        serde_json::to_string(&summary).map_err(|_| "admission summary encoding failed".to_owned())
    })();
    emit_or_fail(result)
}

fn cmd_poll(flags: &std::collections::BTreeMap<String, String>) -> Result<(), ()> {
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
        let enrollment: kiln_core::implementation::Enrollment =
            read_json(&required_path(flags, "--enrollment")?)?;
        let policy: kiln_adapter_linear::policy::LinearIntakePolicy =
            read_json(&required_path(flags, "--policy")?)?;
        let secret_file = required_path(flags, "--secret-file")?;
        let endpoint = flags
            .get("--endpoint")
            .map_or(kiln_adapter_linear::DEFAULT_LINEAR_ENDPOINT, String::as_str);
        let max_pages = optional_u32(
            flags,
            "--max-pages",
            kiln_adapter_linear::intake::MAX_POLL_PAGES,
        )?;
        let timeout_ms = optional_u64(
            flags,
            "--timeout-ms",
            kiln_adapter_linear::http::DEFAULT_CLIENT_TIMEOUT_MS,
        )?;
        let sequence = optional_sequence(flags)?;
        let secret = kiln_adapter_linear::secret::ResolvedSecret::load_from_file(&secret_file)
            .map_err(|error| format!("{error:?}"))?;
        let mut client =
            kiln_adapter_linear::http::LinearGraphQlClient::new(secret, endpoint, timeout_ms)
                .map_err(|error| format!("{error:?}"))?;
        let mut implementer = kiln_implementer::Implementer::open(&database, enrollment)?;
        let summary = kiln_adapter_linear::intake::poll_tracker_into_implementer(
            &policy,
            &mut client,
            max_pages,
            sequence,
            &mut implementer,
        )
        .map_err(|error| format!("{error:?}"))?;
        serde_json::to_string(&summary).map_err(|_| "poll summary encoding failed".to_owned())
    })();
    emit_or_fail(result)
}

fn emit_or_fail(result: Result<String, String>) -> Result<(), ()> {
    match result {
        Ok(json) => {
            println!("{json}");
            Ok(())
        }
        Err(error) => fail(&error),
    }
}

fn parse_flags(values: Vec<String>) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut flags = std::collections::BTreeMap::new();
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

fn reject_unknown_flags(
    flags: &std::collections::BTreeMap<String, String>,
    allowed: &[&str],
) -> Result<(), String> {
    for key in flags.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unsupported flag {key}"));
        }
    }
    Ok(())
}

fn required_path(
    flags: &std::collections::BTreeMap<String, String>,
    key: &str,
) -> Result<std::path::PathBuf, String> {
    let value = flags.get(key).ok_or_else(|| format!("{key} is required"))?;
    let path = std::path::PathBuf::from(value);
    if !path.is_absolute() {
        return Err(format!("{key} must be an absolute path"));
    }
    Ok(path)
}

fn required_u64(
    flags: &std::collections::BTreeMap<String, String>,
    key: &str,
) -> Result<u64, String> {
    let value = flags.get(key).ok_or_else(|| format!("{key} is required"))?;
    value
        .parse::<u64>()
        .map_err(|_| format!("{key} must be a non-negative integer"))
}

fn optional_u32(
    flags: &std::collections::BTreeMap<String, String>,
    key: &str,
    default_value: u32,
) -> Result<u32, String> {
    match flags.get(key) {
        Some(raw) => raw
            .parse::<u32>()
            .map_err(|_| format!("{key} must be a positive integer")),
        None => Ok(default_value),
    }
}

fn optional_u64(
    flags: &std::collections::BTreeMap<String, String>,
    key: &str,
    default_value: u64,
) -> Result<u64, String> {
    match flags.get(key) {
        Some(raw) => raw
            .parse::<u64>()
            .map_err(|_| format!("{key} must be a positive integer")),
        None => Ok(default_value),
    }
}

fn optional_sequence(
    flags: &std::collections::BTreeMap<String, String>,
) -> Result<Option<u64>, String> {
    match flags.get("--sequence") {
        Some(raw) => raw
            .parse::<u64>()
            .map(Some)
            .map_err(|_| "--sequence must be a non-negative integer".to_owned()),
        None => Ok(None),
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Result<T, String> {
    let bytes = std::fs::read(path).map_err(|_| format!("{} is unreadable", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|_| format!("{} is not valid JSON", path.display()))
}

fn fail(message: &str) -> Result<(), ()> {
    eprintln!("kiln-linear-intake: {message}");
    Err(())
}
