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

pub(super) fn run(options: &super::args::RunOptions) -> i32 {
    match serve_with_console_url(
        &options.config,
        options.console_url.as_deref(),
        !options.is_legacy_sync,
        options.is_wal_allowed,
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
    serve_with_console_url(path, None, true, true)
}

fn load_config(
    path: &std::path::Path,
    cli_console_url: Option<&str>,
) -> Result<crate::config::FleetConfig, String> {
    let mut config = crate::config::FleetConfig::load(path)?;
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

fn serve_with_console_url(
    path: &std::path::Path,
    cli_console_url: Option<&str>,
    is_async: bool,
    is_wal_allowed: bool,
) -> Result<(), String> {
    let config = load_config(path, cli_console_url)?;
    let has_wal = super::args::resolve_wal_mode(config.wal_mode, is_wal_allowed);
    let addresses = config.listen_addresses()?;
    let service = std::sync::Arc::new(crate::api::Service::new_with_wal(config, has_wal)?);
    if let Some(rex) =
        kiln_adapter_rex::RexClient::discover_local(&service.config.machine, collect_rex_environment())
    {
        crate::log::info(
            "service.rex_attached",
            serde_json::json!({
                "machine": service.config.machine,
                "executable": rex.config().executable.display().to_string(),
            }),
        );
        service.set_rex(rex);
    }

    let legacy_listeners = if is_async {
        None
    } else {
        Some(crate::server::bind(&addresses)?)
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
