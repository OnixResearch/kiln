//! Minimal static-friendly OnixOS rescue daemon binary speaking `/onix/rescue/1`
//! strictly over authenticated Iroh QUIC (zero HTTP, zero `0.0.0.0` TCP listener).

#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use iroh::RelayMode;
use iroh::endpoint::presets;
use onixos_rescue::{
    DEFAULT_ALLOWLIST_PATH, DEFAULT_RESCUE_UDP_PORT, DEFAULT_SECRET_KEY_PATH, RescueError,
    RescueServer, RescueServerConfig, RescueService, SystemRescueHostConfig, SystemRescueHostPort,
    load_allowlist_from_file, load_secret_key_from_file, spawn_rescue_router,
};

const USAGE: &str = "\
usage: onixos-rescue [options]

Static zero-store OnixOS out-of-band rescue daemon speaking /onix/rescue/1 over Iroh QUIC.

options:
  --allowlist <path>           Ed25519 allowlist JSON (default: /var/lib/onixos-rescue/allowlist.json)
  --secret-key <path>          Iroh Ed25519 secret key (default: /var/lib/onixos-rescue/iroh-secret.key)
  --bind-addr <ip:port>        UDP bind address for Iroh QUIC (default: 127.0.0.1:9429)
  --onix-bin <path>            Explicit path to onix binary for bounded GC
  --gc-lock <path>             GC exclusive lock path (default: /nix/var/onixos/gc.lock)
  --current-system <path>      Active system symlink (default: /run/current-system)
  --profiles-dir <path>        NixOS system profiles directory (default: /nix/var/nix/profiles)
  --blessed-generation <path>  Blessed generation JSON (default: /var/lib/onixos-boot/blessed-generation.json)
  --rollback-attempts <path>   Rollback attempts guard (default: /var/lib/onixos-boot/rollback-attempts)
  --boot-entries-dir <path>    systemd-boot entries dir (default: /boot/loader/entries)
  --grub-cfg <path>            GRUB config path (default: /boot/grub/grub.cfg)
  --max-concurrent <n>         Maximum concurrent QUIC rescue streams (default: 4)
  -h, --help                   Print this help message";

#[derive(Clone, Debug, Eq, PartialEq)]
enum CliAction {
    Help,
    Serve(Box<DaemonCliConfig>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct DaemonCliConfig {
    allowlist_path: PathBuf,
    secret_key_path: PathBuf,
    bind_addr: SocketAddr,
    host_config: SystemRescueHostConfig,
    server_config: RescueServerConfig,
}

fn next_flag_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, RescueError> {
    *idx = idx.saturating_add(1);
    args.get(*idx)
        .cloned()
        .ok_or_else(|| RescueError::InvalidRequest {
            reason: format!("flag '{flag}' requires a value"),
        })
}

fn apply_host_path_flag(
    flag: &str,
    value: String,
    host_config: &mut SystemRescueHostConfig,
) -> Result<(), RescueError> {
    let path = PathBuf::from(value);
    match flag {
        "--onix-bin" => host_config.onix_bin = path,
        "--gc-lock" => host_config.gc_lock_path = path,
        "--current-system" => host_config.current_system_path = path,
        "--profiles-dir" => host_config.system_profiles_dir = path,
        "--blessed-generation" => host_config.blessed_generation_path = path,
        "--rollback-attempts" => host_config.rollback_attempts_path = path,
        "--boot-entries-dir" => host_config.boot_entries_dir = path,
        "--grub-cfg" => host_config.grub_cfg_path = path,
        other => {
            return Err(RescueError::InvalidRequest {
                reason: format!("unexpected argument '{other}'"),
            });
        }
    }
    Ok(())
}

fn parse_cli_args(args: &[String]) -> Result<CliAction, RescueError> {
    let mut allowlist_path = PathBuf::from(DEFAULT_ALLOWLIST_PATH);
    let mut secret_key_path = PathBuf::from(DEFAULT_SECRET_KEY_PATH);
    let mut bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_RESCUE_UDP_PORT);
    let mut host_config = SystemRescueHostConfig::production_defaults();
    let mut server_config = RescueServerConfig::standard();

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" | "help" => return Ok(CliAction::Help),
            "--allowlist" => {
                allowlist_path = PathBuf::from(next_flag_value(args, &mut idx, "--allowlist")?);
            }
            "--secret-key" => {
                secret_key_path = PathBuf::from(next_flag_value(args, &mut idx, "--secret-key")?);
            }
            "--bind-addr" => {
                let raw = next_flag_value(args, &mut idx, "--bind-addr")?;
                bind_addr =
                    raw.parse::<SocketAddr>()
                        .map_err(|err| RescueError::InvalidRequest {
                            reason: format!("invalid --bind-addr '{raw}': {err}"),
                        })?;
            }
            "--max-concurrent" => {
                let raw = next_flag_value(args, &mut idx, "--max-concurrent")?;
                server_config.max_concurrent_streams =
                    raw.parse::<u64>()
                        .map_err(|err| RescueError::InvalidRequest {
                            reason: format!("invalid --max-concurrent '{raw}': {err}"),
                        })?;
            }
            flag @ ("--onix-bin"
            | "--gc-lock"
            | "--current-system"
            | "--profiles-dir"
            | "--blessed-generation"
            | "--rollback-attempts"
            | "--boot-entries-dir"
            | "--grub-cfg") => {
                let value = next_flag_value(args, &mut idx, flag)?;
                apply_host_path_flag(flag, value, &mut host_config)?;
            }
            other => {
                return Err(RescueError::InvalidRequest {
                    reason: format!("unexpected argument '{other}'"),
                });
            }
        }
        idx = idx.saturating_add(1);
    }

    let _permits = server_config.validate()?;
    Ok(CliAction::Serve(Box::new(DaemonCliConfig {
        allowlist_path,
        secret_key_path,
        bind_addr,
        host_config,
        server_config,
    })))
}

async fn run_daemon(config: DaemonCliConfig) -> Result<(), RescueError> {
    let allowed_peers = load_allowlist_from_file(&config.allowlist_path)?;
    let secret_key = load_secret_key_from_file(&config.secret_key_path)?;
    let host = Arc::new(SystemRescueHostPort::new(config.host_config));
    let service = Arc::new(RescueService::new(host));
    let server = RescueServer::new(allowed_peers, service, config.server_config)?;

    let endpoint = iroh::Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .secret_key(secret_key)
        .bind_addr(config.bind_addr)
        .map_err(|err| RescueError::Transport {
            detail: format!("failed to configure bind_addr {}: {err}", config.bind_addr),
        })?
        .bind()
        .await
        .map_err(|err| RescueError::Transport {
            detail: format!("failed to bind Iroh QUIC rescue endpoint: {err}"),
        })?;

    let endpoint_id = endpoint.id();
    let router = spawn_rescue_router(endpoint, server);
    eprintln!(
        "onixos-rescue listening on {} (endpoint_id={endpoint_id}, alpn=/onix/rescue/1)",
        config.bind_addr
    );

    if let Err(err) = tokio::signal::ctrl_c().await {
        eprintln!("onixos-rescue signal handler error: {err}");
    }
    let _shutdown = tokio::time::timeout(Duration::from_secs(5), router.shutdown()).await;
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let action = match parse_cli_args(&args) {
        Ok(action) => action,
        Err(err) => {
            eprintln!("onixos-rescue: {err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let CliAction::Serve(config) = action else {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("onixos-rescue: failed to build tokio runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    match runtime.block_on(run_daemon(*config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("onixos-rescue: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use onixos_rescue::{
        DEFAULT_BLESSED_GENERATION_PATH, DEFAULT_BOOT_ENTRIES_DIR, DEFAULT_CURRENT_SYSTEM_PATH,
        DEFAULT_GC_LOCK_PATH, DEFAULT_GRUB_CFG_PATH, DEFAULT_ROLLBACK_ATTEMPTS_PATH,
        DEFAULT_SYSTEM_PROFILES_DIR,
    };

    use super::*;

    #[test]
    fn cli_parser_defaults_to_loopback_and_canonical_paths() -> Result<(), RescueError> {
        assert_eq!(parse_cli_args(&["--help".to_owned()])?, CliAction::Help);

        let CliAction::Serve(cfg) = parse_cli_args(&[])? else {
            return Err(RescueError::InvalidRequest {
                reason: "expected Serve action".to_owned(),
            });
        };
        assert_eq!(cfg.allowlist_path, PathBuf::from(DEFAULT_ALLOWLIST_PATH));
        assert_eq!(cfg.secret_key_path, PathBuf::from(DEFAULT_SECRET_KEY_PATH));
        assert_eq!(
            cfg.bind_addr,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_RESCUE_UDP_PORT)
        );
        assert_eq!(
            cfg.host_config.gc_lock_path,
            PathBuf::from(DEFAULT_GC_LOCK_PATH)
        );
        assert_eq!(
            cfg.host_config.current_system_path,
            PathBuf::from(DEFAULT_CURRENT_SYSTEM_PATH)
        );
        assert_eq!(
            cfg.host_config.system_profiles_dir,
            PathBuf::from(DEFAULT_SYSTEM_PROFILES_DIR)
        );
        assert_eq!(
            cfg.host_config.blessed_generation_path,
            PathBuf::from(DEFAULT_BLESSED_GENERATION_PATH)
        );
        assert_eq!(
            cfg.host_config.rollback_attempts_path,
            PathBuf::from(DEFAULT_ROLLBACK_ATTEMPTS_PATH)
        );
        assert_eq!(
            cfg.host_config.boot_entries_dir,
            PathBuf::from(DEFAULT_BOOT_ENTRIES_DIR)
        );
        assert_eq!(
            cfg.host_config.grub_cfg_path,
            PathBuf::from(DEFAULT_GRUB_CFG_PATH)
        );

        assert!(parse_cli_args(&["--unknown-flag".to_owned()]).is_err());
        assert!(parse_cli_args(&["--max-concurrent".to_owned(), "0".to_owned()]).is_err());
        Ok(())
    }
}
