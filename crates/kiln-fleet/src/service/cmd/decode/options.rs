//! Parsers for `run`, `check-config`, and `acp` CLI flags.

pub(in crate::service::cmd) fn parse_run(
    arguments: &[String],
) -> Result<super::super::args::RunOptions, super::super::args::Usage> {
    let mut parsed = super::super::args::Flags::new();
    let mut cluster_peers = Vec::new();
    let mut cluster_peer_apis = Vec::new();
    let mut is_legacy_sync = false;
    let mut is_unified = false;
    let mut is_wal_allowed = true;
    let mut is_cluster_bootstrap = false;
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
            "--cluster-bootstrap" => {
                if is_cluster_bootstrap {
                    return Err(super::super::args::Usage(
                        "--cluster-bootstrap is repeated".into(),
                    ));
                }
                is_cluster_bootstrap = true;
            }
            "--config"
            | "--console-url"
            | "--secrets-kek-file"
            | "--cluster-node-id"
            | "--cluster-listen"
            | "--cluster-key-file"
            | "--cluster-state-dir"
            | "--cluster-tick-ms"
            | "--cluster-preferred-leader" => {
                let value = iterator
                    .next()
                    .ok_or_else(|| super::super::args::Usage(format!("{arg} needs a value")))?;
                if parsed.insert(arg.clone(), value.clone()).is_some() {
                    return Err(super::super::args::Usage(format!("{arg} is repeated")));
                }
            }
            "--cluster-peer" => {
                let value = iterator
                    .next()
                    .ok_or_else(|| super::super::args::Usage(format!("{arg} needs a value")))?;
                cluster_peers.push(value.clone());
            }
            "--cluster-peer-api" => {
                let value = iterator
                    .next()
                    .ok_or_else(|| super::super::args::Usage(format!("{arg} needs a value")))?;
                cluster_peer_apis.push(value.clone());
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
    let cluster = parse_cluster_flags(
        &parsed,
        cluster_peers,
        cluster_peer_apis,
        is_cluster_bootstrap,
    )?;
    if cluster.is_some() && !is_unified {
        return Err(super::super::args::Usage(
            "--cluster-* flags require --unified".into(),
        ));
    }
    Ok(super::super::args::RunOptions {
        config,
        console_url: parsed.get("--console-url").cloned(),
        secrets_kek_file: parsed
            .get("--secrets-kek-file")
            .map(std::path::PathBuf::from),
        is_legacy_sync,
        is_unified,
        is_wal_allowed,
        cluster,
    })
}

/// All-or-none: `--cluster-node-id`, `--cluster-listen`, `--cluster-key-file`
/// and at least two `--cluster-peer` values, or none of them. Optional
/// `--cluster-peer-api`, `--cluster-state-dir`, `--cluster-bootstrap`,
/// `--cluster-tick-ms`, and `--cluster-preferred-leader` are only valid when
/// cluster mode is active.
fn parse_cluster_flags(
    parsed: &super::super::args::Flags,
    peers: Vec<String>,
    peer_apis: Vec<String>,
    is_bootstrap: bool,
) -> Result<Option<super::super::args::ClusterFlags>, super::super::args::Usage> {
    const SINGLE: [&str; 3] = [
        "--cluster-node-id",
        "--cluster-listen",
        "--cluster-key-file",
    ];
    let present = SINGLE
        .iter()
        .filter(|name| parsed.contains_key(**name))
        .count();
    let state_dir = parsed
        .get("--cluster-state-dir")
        .map(std::path::PathBuf::from);
    let raw_tick_ms = parsed.get("--cluster-tick-ms");
    let preferred_leader = parsed.get("--cluster-preferred-leader").cloned();
    if present == 0
        && peers.is_empty()
        && peer_apis.is_empty()
        && state_dir.is_none()
        && !is_bootstrap
        && raw_tick_ms.is_none()
        && preferred_leader.is_none()
    {
        return Ok(None);
    }
    if present != SINGLE.len() {
        return Err(super::super::args::Usage(
            "cluster mode needs --cluster-node-id, --cluster-listen, --cluster-key-file and --cluster-peer together".into(),
        ));
    }
    if peers.len() < 2 {
        return Err(super::super::args::Usage(
            "cluster mode needs at least two --cluster-peer ID=HOST:PORT values (3 or 5 voters)"
                .into(),
        ));
    }
    let tick_ms = raw_tick_ms
        .map(|raw| {
            let min = crate::orchestrate::plane::cluster::MIN_TICK_MS;
            let max = crate::orchestrate::plane::cluster::MAX_TICK_MS;
            let ms = raw.parse::<u64>().map_err(|_| {
                super::super::args::Usage(format!(
                    "--cluster-tick-ms must be an integer in {min}..={max}"
                ))
            })?;
            if !(min..=max).contains(&ms) {
                return Err(super::super::args::Usage(format!(
                    "--cluster-tick-ms must be in {min}..={max}, got {ms}"
                )));
            }
            Ok(ms)
        })
        .transpose()?;
    if preferred_leader.as_deref().is_some_and(str::is_empty) {
        return Err(super::super::args::Usage(
            "--cluster-preferred-leader must be non-empty".into(),
        ));
    }
    Ok(Some(super::super::args::ClusterFlags {
        node_id: super::super::args::required(parsed, "--cluster-node-id")?,
        listen: super::super::args::required(parsed, "--cluster-listen")?,
        peers,
        peer_apis,
        key_file: std::path::PathBuf::from(super::super::args::required(
            parsed,
            "--cluster-key-file",
        )?),
        state_dir,
        is_bootstrap,
        tick_ms,
        preferred_leader,
    }))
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
