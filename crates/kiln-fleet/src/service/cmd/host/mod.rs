//! Daemon startup, configuration checks, and top-level service supervision.

mod servers;

pub(super) fn check_config(options: &super::args::CheckConfigOptions) -> i32 {
    match crate::config::check_config_files(
        &options.config,
        options.inventory.as_deref(),
        options.enrollment.as_deref(),
        options.should_skip_path_existence,
    ) {
        Ok(report) => match serde_json::to_string(&report) {
            Ok(encoded) => {
                println!("{encoded}");
                super::EXIT_OK
            }
            Err(error) => super::transport::refused(&serde_json::json!({
                "ok": false,
                "valid": false,
                "error": format!("failed to serialize check-config report: {error}"),
            })),
        },
        Err(error) => super::transport::refused(&serde_json::json!({
            "ok": false,
            "valid": false,
            "error": error,
        })),
    }
}

pub(super) fn render_verification_profile(repository: &str) -> i32 {
    match crate::config::render_default_verification_profile(repository) {
        Ok((_id, profile)) => match serde_json::to_string(&profile) {
            Ok(encoded) => {
                print!("{encoded}");
                super::EXIT_OK
            }
            Err(error) => super::transport::refused(&serde_json::json!({
                "ok": false,
                "error": format!("failed to serialize verification profile: {error}"),
            })),
        },
        Err(error) => super::transport::refused(&serde_json::json!({
            "ok": false,
            "error": error,
        })),
    }
}

pub(super) fn run(options: &super::args::RunOptions) -> i32 {
    let mode = if options.is_unified {
        ServeMode::Unified
    } else if options.is_legacy_sync {
        ServeMode::LegacySync
    } else {
        ServeMode::Async
    };
    match serve_with_console_url(
        &options.config,
        options.console_url.as_deref(),
        options.secrets_kek_file.as_deref(),
        mode,
        options.is_wal_allowed,
        options.cluster.as_ref(),
    ) {
        Ok(()) => super::EXIT_OK,
        Err(error) => {
            crate::log::warn("service.failed", serde_json::json!({ "error": error }));
            super::transport::refused(&serde_json::json!({ "error": error }))
        }
    }
}

/// Start the API listeners and the dispatch thread, then wait on them.
///
/// # Errors
/// Returns a start-up diagnostic.
pub fn serve(path: &std::path::Path) -> Result<(), String> {
    serve_with_console_url(path, None, None, ServeMode::Async, true, None)
}

fn load_config(
    path: &std::path::Path,
    cli_console_url: Option<&str>,
    cli_secrets_kek_file: Option<&std::path::Path>,
) -> Result<crate::config::FleetConfig, String> {
    let mut config = crate::config::FleetConfig::load(path)?;
    if let Some(kek_path) = cli_secrets_kek_file {
        config.secrets_kek_file = Some(kek_path.to_path_buf());
    }
    if let Some(raw) = cli_console_url {
        config.console_url = Some(crate::config::validate_console_url(raw)?);
    } else if config.console_url.is_none()
        && let Some(raw_os) = crate::runtime::env_var_os(crate::config::CONSOLE_URL_ENVIRONMENT)
    {
        let raw = raw_os.into_string().map_err(|_| {
            format!(
                "{} is not valid UTF-8",
                crate::config::CONSOLE_URL_ENVIRONMENT
            )
        })?;
        config.console_url = Some(crate::config::validate_console_url(&raw)?);
    }
    Ok(config)
}

fn collect_rex_environment() -> Vec<(String, String)> {
    const KEYS: [&str; 7] = [
        "HOME",
        "PATH",
        "USER",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "REX_SERVER",
        "REX_HOST",
    ];
    let mut env = Vec::with_capacity(KEYS.len());
    for key in KEYS {
        if let Some(val) = crate::runtime::env_var_os(key).and_then(|v| v.into_string().ok()) {
            env.push((key.to_owned(), val));
        }
    }
    env
}

/// Transport/supervision composition selected by `kiln-fleet run`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ServeMode {
    /// Async listeners plus a separately joined dispatch thread (default).
    Async,
    /// Synchronous accept threads plus the dispatch thread (`--legacy-sync`).
    LegacySync,
    /// One supervised runtime for authority, watch observer and CI triggers (`--unified`).
    Unified,
}

fn serve_with_console_url(
    path: &std::path::Path,
    cli_console_url: Option<&str>,
    cli_secrets_kek_file: Option<&std::path::Path>,
    mode: ServeMode,
    is_wal_allowed: bool,
    cluster: Option<&super::args::ClusterFlags>,
) -> Result<(), String> {
    let config = load_config(path, cli_console_url, cli_secrets_kek_file)?;
    let has_wal = super::args::resolve_wal_mode(config.wal_mode, is_wal_allowed);
    let addresses = config.listen_addresses()?;
    // The key file is read (and the secret derived) before anything binds.
    let default_state_dir = match config.implementer.database.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("raft-state"),
        _ => std::path::PathBuf::from("raft-state"),
    };
    let cluster = cluster
        .map(|flags| {
            let mut settings = crate::orchestrate::plane::ClusterSettings::from_flags(
                &flags.node_id,
                &flags.listen,
                &flags.peers,
                &flags.key_file,
            )?;
            if let Some(tick_ms) = flags.tick_ms {
                settings = settings.with_tick(std::time::Duration::from_millis(tick_ms));
            }
            if let Some(preferred_leader) = &flags.preferred_leader {
                settings = settings.with_preferred_leader(preferred_leader.clone());
            }
            settings = settings.with_peer_api_specs(&flags.peer_apis)?;
            settings.state_dir = Some(
                flags
                    .state_dir
                    .clone()
                    .unwrap_or_else(|| default_state_dir.clone()),
            );
            settings.bootstrap = flags.is_bootstrap;
            settings.validate()?;
            Ok::<_, crate::orchestrate::plane::cluster::RaftClusterError>(settings)
        })
        .transpose()
        .map_err(|error| error.to_string())?;
    let service = std::sync::Arc::new(crate::api::Service::new_with_wal(config, has_wal)?);
    if let Some(rex) = kiln_adapter_rex::RexClient::discover_local(
        &service.config.machine,
        collect_rex_environment(),
    ) {
        crate::log::info(
            "service.rex_attached",
            serde_json::json!({
                "machine": service.config.machine,
                "executable": rex.config().executable.display().to_string(),
            }),
        );
        service.set_rex(rex);
    }

    if mode == ServeMode::Unified {
        servers::spawn_observer_thread(&service);
        servers::spawn_sighup_reloader(std::sync::Arc::clone(&service));
        return crate::server::run_unified(crate::server::UnifiedPlan {
            service,
            addresses,
            limits: servers::default_async_limits(),
            has_wal,
            cluster,
        });
    }

    let legacy_listeners = if mode == ServeMode::LegacySync {
        Some(crate::server::bind(&addresses)?)
    } else {
        None
    };

    let dispatch = servers::spawn_dispatch_thread(&service)?;
    servers::spawn_observer_thread(&service);
    servers::spawn_sighup_reloader(std::sync::Arc::clone(&service));

    if let Some(listeners) = legacy_listeners {
        servers::run_legacy_listeners(listeners, &service, dispatch, has_wal)?;
    } else {
        servers::run_async_listeners(&addresses, &service, dispatch, has_wal)?;
    }
    Err("the service threads stopped".to_owned())
}
