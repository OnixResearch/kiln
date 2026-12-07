//! Parsers for `run`, `check-config`, and `acp` CLI flags.

pub(in crate::service::cmd) fn parse_run(
    arguments: &[String],
) -> Result<super::super::args::RunOptions, super::super::args::Usage> {
    let mut parsed = super::super::args::Flags::new();
    let mut is_legacy_sync = false;
    let mut is_unified = false;
    let mut is_wal_allowed = true;
    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "--legacy-sync" => {
                if is_legacy_sync {
                    return Err(super::super::args::Usage(
                        "--legacy-sync is repeated".into(),
                    ));
                }
                is_legacy_sync = true;
            }
            "--unified" => {
                if is_unified {
                    return Err(super::super::args::Usage("--unified is repeated".into()));
                }
                is_unified = true;
            }
            "--no-wal" => {
                if !is_wal_allowed {
                    return Err(super::super::args::Usage("--no-wal is repeated".into()));
                }
                is_wal_allowed = false;
            }
            "--config" | "--console-url" => {
                let value = iterator
                    .next()
                    .ok_or_else(|| super::super::args::Usage(format!("{arg} needs a value")))?;
                if parsed.insert(arg.clone(), value.clone()).is_some() {
                    return Err(super::super::args::Usage(format!("{arg} is repeated")));
                }
            }
            other => {
                return Err(super::super::args::Usage(format!(
                    "unknown argument {other}"
                )));
            }
        }
    }
    if is_unified && is_legacy_sync {
        return Err(super::super::args::Usage(
            "--unified and --legacy-sync are mutually exclusive".into(),
        ));
    }
    let config = std::path::PathBuf::from(super::super::args::required(&parsed, "--config")?);
    Ok(super::super::args::RunOptions {
        config,
        console_url: parsed.get("--console-url").cloned(),
        is_legacy_sync,
        is_unified,
        is_wal_allowed,
    })
}

pub(in crate::service::cmd) fn parse_check_config(
    arguments: &[String],
) -> Result<super::super::args::CheckConfigOptions, super::super::args::Usage> {
    let mut parsed = super::super::args::Flags::new();
    let mut should_skip_path_existence = false;
    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "--skip-path-existence" => {
                if should_skip_path_existence {
                    return Err(super::super::args::Usage(
                        "--skip-path-existence is repeated".into(),
                    ));
                }
                should_skip_path_existence = true;
            }
            "--config" | "--inventory" | "--enrollment" => {
                let value = iterator
                    .next()
                    .ok_or_else(|| super::super::args::Usage(format!("{arg} needs a value")))?;
                if parsed.insert(arg.clone(), value.clone()).is_some() {
                    return Err(super::super::args::Usage(format!("{arg} is repeated")));
                }
            }
            other => {
                return Err(super::super::args::Usage(format!(
                    "unknown argument {other}"
                )));
            }
        }
    }
    let config = std::path::PathBuf::from(super::super::args::required(&parsed, "--config")?);
    Ok(super::super::args::CheckConfigOptions {
        config,
        inventory: parsed.get("--inventory").map(std::path::PathBuf::from),
        enrollment: parsed.get("--enrollment").map(std::path::PathBuf::from),
        should_skip_path_existence,
    })
}

pub(in crate::service::cmd) fn parse_acp_flags(
    rest: &[String],
) -> Result<(super::super::args::Flags, bool), super::super::args::Usage> {
    let mut filtered = Vec::with_capacity(rest.len());
    let mut is_permission_required = false;
    for arg in rest {
        if arg == "--require-permission" {
            is_permission_required = true;
        } else {
            filtered.push(arg.clone());
        }
    }
    let parsed = super::super::args::flags(&filtered, &[], &["--server", "--mode"])?;
    Ok((parsed, is_permission_required))
}
