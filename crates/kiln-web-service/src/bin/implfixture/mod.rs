mod admit;
mod bindplan;
mod rules;
mod slot;
mod stage;
mod wire;

use std::io::{Read as _, Write as _};

const MAX_INPUT: u64 = 16 * 1024 * 1024;
const MAX_OUTPUT: usize = 16 * 1024 * 1024;
const MAX_FLAGS: usize = 16;

pub(super) const USAGE: &str = "usage: kiln-implementation-fixture prepare-ci --verification-profile ABS_PROFILE --service-profile-template ABS_SEED | prepare-intake --database DB --enrollment FILE | bind-execution --database DB --enrollment FILE --attempt ID --fence N --worker-request FILE --dispatch-plan-template FILE [--projected-workspace-route FILE] | prepare-remote --profile ABS_NATIVE_REMOTE_JSON | prepare-remote-template --profile ABS_NATIVE_REMOTE_JSON";

pub(super) fn diagnostic(error: kiln_core::types::Diagnostic) -> String {
    format!("{}: {}", error.code, error.message)
}

pub(super) fn read_json<T: serde::de::DeserializeOwned>(
    path: &std::path::Path,
) -> Result<T, String> {
    if !path.is_absolute() {
        return Err("input path must be absolute".into());
    }
    let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > MAX_INPUT {
        return Err("input must be a bounded ordinary file".into());
    }
    let capacity = usize::try_from(metadata.len())
        .map_err(|_| "input size exceeds address space".to_owned())?;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::with_capacity(capacity);
    file.take(MAX_INPUT.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let read_len = u64::try_from(bytes.len()).map_err(|_| "input exceeds byte bound".to_owned())?;
    if read_len > MAX_INPUT {
        return Err("input exceeds byte bound".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

pub(super) fn required(
    args: &std::collections::BTreeMap<String, String>,
    key: &str,
) -> Result<std::path::PathBuf, String> {
    let raw = args.get(key).ok_or_else(|| format!("{key} required"))?;
    let path = std::path::PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(format!("{key} must be absolute"));
    }
    Ok(path)
}

pub(super) fn exact_flags(
    flags: &std::collections::BTreeMap<String, String>,
    expected: &[&str],
) -> Result<(), String> {
    if flags.len() != expected.len() || expected.iter().any(|k| !flags.contains_key(*k)) {
        return Err(USAGE.into());
    }
    Ok(())
}

pub(super) fn fixture_scope(
    work: &kiln_core::implementation::ImplementationWork,
    enrollment: &kiln_core::implementation::Enrollment,
) -> Result<(), String> {
    if work.repository != "qualification/disposable"
        || work.project != "qualification"
        || work.actor != "operator"
        || enrollment.repositories
            != std::collections::BTreeSet::from(["qualification/disposable".to_owned()])
        || enrollment.actors != std::collections::BTreeSet::from(["operator".to_owned()])
    {
        return Err("fixture work/enrollment must be exactly qualification/disposable, qualification, operator".into());
    }
    Ok(())
}

fn parse(
    mut args: impl Iterator<Item = String>,
) -> Result<(String, std::collections::BTreeMap<String, String>), String> {
    let op = args.next().ok_or(USAGE)?;
    if ![
        "prepare-ci",
        "prepare-intake",
        "bind-execution",
        "prepare-remote",
        "prepare-remote-template",
    ]
    .contains(&op.as_str())
    {
        return Err(USAGE.into());
    }
    let mut flags = std::collections::BTreeMap::new();
    while let Some(key) = args.next() {
        if !key.starts_with("--") {
            return Err(format!("unexpected argument {key}"));
        }
        if flags.len() >= MAX_FLAGS {
            return Err("too many fixture arguments".into());
        }
        let val = args
            .next()
            .ok_or_else(|| format!("missing value for {key}"))?;
        if flags.insert(key.clone(), val).is_some() {
            return Err(format!("duplicate {key}"));
        }
    }
    Ok((op, flags))
}

pub(super) fn run(args: impl Iterator<Item = String>) -> Result<(), String> {
    let (op, flags) = parse(args)?;
    let result = match op.as_str() {
        "prepare-ci" => stage::prepare_ci(&flags)?,
        "prepare-intake" => stage::prepare_intake(&flags)?,
        "bind-execution" => wire::bind_execution(&flags)?,
        "prepare-remote" => stage::prepare_remote(&flags)?,
        "prepare-remote-template" => stage::prepare_remote_template(&flags)?,
        _ => return Err(USAGE.into()),
    };
    let bytes = serde_json::to_vec(&result).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_OUTPUT {
        return Err("helper output exceeds 16 MiB bound".into());
    }
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(&bytes)
        .and_then(|()| stdout.write_all(b"\n"))
        .map_err(|e| e.to_string())?;
    Ok(())
}
