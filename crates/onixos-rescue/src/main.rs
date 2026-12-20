//! Minimal static-friendly OnixOS rescue daemon binary speaking `/onix/rescue/1`
//! strictly over authenticated Iroh QUIC (zero HTTP, zero `0.0.0.0` TCP listener).

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::presets;
use iroh::{EndpointId, RelayMode, SecretKey};
use onix_fleet_wire_core::MAX_FLEET_MANIFEST_BYTES;
use onixos_rescue::{
    DEFAULT_ALLOWLIST_PATH, DEFAULT_PROBE_TIMEOUT_SECS, DEFAULT_RESCUE_UDP_PORT,
    DEFAULT_SECRET_KEY_PATH, FORBIDDEN_RESCUE_HTTP_PORT, MAX_PROBE_TIMEOUT_SECS, RESCUE_ALPN_STR,
    RESCUE_TRANSPORT_POLICY_IROH_ONLY, RescueError, RescueProbeConfig, RescueServer,
    RescueServerConfig, RescueService, SystemRescueHostConfig, SystemRescueHostPort,
    build_probe_error_report, execute_rescue_probe, generate_and_write_secret_key,
    load_allowlist_from_file, load_secret_key_from_file, parse_target_endpoint_id,
    read_regular_bytes_bounded, spawn_rescue_router, validate_direct_addr,
};

const USAGE: &str = "\
usage:
  onixos-rescue [rescue-serve] [options]
  onixos-rescue keygen --out <path> [--force]
  onixos-rescue probe --endpoint-id <64-hex> --direct-addr <ip:port> --key-file <path> [--alpn /onix/rescue/1] [--timeout-secs <n>] [--json]

Static zero-store OnixOS out-of-band rescue daemon speaking /onix/rescue/1 over Iroh QUIC.

options (rescue-serve):
  --allowlist <path>           Ed25519 allowlist JSON (default: /var/lib/onixos-rescue/allowlist.json)
  --key-file <path>            Iroh Ed25519 secret key (default: /var/lib/onixos-rescue/iroh-secret.key)
  --secret-key <path>          Alias for --key-file
  --fleet-registry <path>      Optional fleet registry JSON verified symlink-safe at startup
  --alpn <alpn>                Iroh ALPN (must be /onix/rescue/1)
  --transport-policy <policy>  Transport policy (must be iroh_only)
  --udp-port <port>            UDP port for Iroh QUIC (default: 9429; 0 and 7782 forbidden)
  --bind-addr <ip[:port]>      UDP bind IP or IP:port (default: 127.0.0.1:<udp-port>)
  --onix-bin <path>            Explicit path to onix binary for bounded GC
  --gc-lock <path>             GC exclusive lock path (default: /nix/var/onixos/gc.lock)
  --current-system <path>      Active system symlink (default: /run/current-system)
  --profiles-dir <path>        NixOS system profiles directory (default: /nix/var/nix/profiles)
  --blessed-generation <path>  Blessed generation JSON (default: /var/lib/onixos-boot/blessed-generation.json)
  --rollback-attempts <path>   Rollback attempts guard (default: /var/lib/onixos-boot/rollback-attempts)
  --boot-entries-dir <path>    systemd-boot entries dir (default: /boot/loader/entries)
  --grub-cfg <path>            GRUB config path (default: /boot/grub/grub.cfg)
  --max-concurrent <n>         Maximum concurrent QUIC rescue streams (default: 4)
  -h, --help                   Print this help message

options (keygen):
  --out <path>                 Destination file path for the generated Iroh Ed25519 secret key
  --force                      Overwrite an existing regular key file (never follows symlinks)

options (probe):
  --endpoint-id <64-hex>       Target host canonical lowercase 64-hex Ed25519 Iroh EndpointId
  --direct-addr <ip:port>      Direct LAN socket address of target onixos-rescue-iroh.service
  --key-file <path>            Caller Iroh Ed25519 secret key file (symlink-safe)
  --secret-key <path>          Alias for --key-file
  --alpn <alpn>                Iroh ALPN (default: /onix/rescue/1; must be /onix/rescue/1)
  --timeout-secs <n>           End-to-end probe timeout in seconds (default: 10; 1..=300)
  --json                       Emit structured JSON report with Rising-Tide cross_host_live observation";

#[derive(Clone, Debug, Eq, PartialEq)]
enum CliAction {
    Help,
    Keygen(KeygenCliConfig),
    Probe(Box<ProbeCliConfig>),
    Serve(Box<DaemonCliConfig>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct KeygenCliConfig {
    out_path: PathBuf,
    force: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ProbeCliConfig {
    probe: RescueProbeConfig,
    json: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct DaemonCliConfig {
    allowlist_path: PathBuf,
    secret_key_path: PathBuf,
    fleet_registry_path: Option<PathBuf>,
    bind_addr: SocketAddr,
    host_config: SystemRescueHostConfig,
    server_config: RescueServerConfig,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BindAddrArg {
    Socket(SocketAddr),
    Ip(IpAddr),
}

fn next_flag_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, RescueError> {
    *idx = idx.saturating_add(1);
    args.get(*idx)
        .cloned()
        .ok_or_else(|| RescueError::InvalidRequest {
            reason: format!("flag '{flag}' requires a value"),
        })
}

fn next_non_empty_path(
    args: &[String],
    idx: &mut usize,
    flag: &str,
) -> Result<PathBuf, RescueError> {
    let raw = next_flag_value(args, idx, flag)?;
    if raw.trim().is_empty() {
        return Err(RescueError::InvalidRequest {
            reason: format!("flag '{flag}' requires a non-empty path"),
        });
    }
    Ok(PathBuf::from(raw))
}

fn validate_udp_port(port: u16, flag: &str) -> Result<u16, RescueError> {
    if port == 0 || port == FORBIDDEN_RESCUE_HTTP_PORT {
        return Err(RescueError::InvalidRequest {
            reason: format!(
                "invalid {flag} port {port}: port must be non-zero and not {FORBIDDEN_RESCUE_HTTP_PORT}"
            ),
        });
    }
    Ok(port)
}

fn parse_bind_addr_arg(raw: &str) -> Result<BindAddrArg, RescueError> {
    if let Ok(sock) = raw.parse::<SocketAddr>() {
        return Ok(BindAddrArg::Socket(sock));
    }
    if let Ok(ip) = raw.parse::<IpAddr>() {
        return Ok(BindAddrArg::Ip(ip));
    }
    Err(RescueError::InvalidRequest {
        reason: format!("invalid --bind-addr '{raw}': expected <ip:port> or <ip>"),
    })
}

fn resolve_bind_addr(
    bind_addr_arg: Option<BindAddrArg>,
    udp_port_arg: Option<u16>,
) -> Result<SocketAddr, RescueError> {
    let validated_udp_port = match udp_port_arg {
        Some(port) => Some(validate_udp_port(port, "--udp-port")?),
        None => None,
    };

    match bind_addr_arg {
        Some(BindAddrArg::Socket(sock)) => {
            let sock_port = validate_udp_port(sock.port(), "--bind-addr")?;
            if let Some(udp_port) = validated_udp_port
                && sock_port != udp_port
            {
                return Err(RescueError::InvalidRequest {
                    reason: format!(
                        "--bind-addr port {sock_port} conflicts with --udp-port {udp_port}"
                    ),
                });
            }
            Ok(sock)
        }
        Some(BindAddrArg::Ip(ip)) => {
            let port = validated_udp_port.unwrap_or(DEFAULT_RESCUE_UDP_PORT);
            Ok(SocketAddr::new(ip, port))
        }
        None => {
            let port = validated_udp_port.unwrap_or(DEFAULT_RESCUE_UDP_PORT);
            Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
        }
    }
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

fn parse_keygen_args(args: &[String]) -> Result<CliAction, RescueError> {
    let mut out_path: Option<PathBuf> = None;
    let mut force = false;
    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" | "help" => return Ok(CliAction::Help),
            "--out" => {
                out_path = Some(next_non_empty_path(args, &mut idx, "--out")?);
            }
            "--force" => {
                force = true;
            }
            other => {
                return Err(RescueError::InvalidRequest {
                    reason: format!("unexpected keygen argument '{other}'"),
                });
            }
        }
        idx = idx.saturating_add(1);
    }

    let Some(out_path) = out_path else {
        return Err(RescueError::InvalidRequest {
            reason: "keygen requires --out <path>".to_owned(),
        });
    };
    Ok(CliAction::Keygen(KeygenCliConfig { out_path, force }))
}

fn parse_serve_args(args: &[String]) -> Result<CliAction, RescueError> {
    let mut allowlist_path = PathBuf::from(DEFAULT_ALLOWLIST_PATH);
    let mut secret_key_path = PathBuf::from(DEFAULT_SECRET_KEY_PATH);
    let mut fleet_registry_path: Option<PathBuf> = None;
    let mut bind_addr_arg: Option<BindAddrArg> = None;
    let mut udp_port_arg: Option<u16> = None;
    let mut host_config = SystemRescueHostConfig::production_defaults();
    let mut server_config = RescueServerConfig::standard();

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" | "help" => return Ok(CliAction::Help),
            "--allowlist" => {
                allowlist_path = next_non_empty_path(args, &mut idx, "--allowlist")?;
            }
            flag @ ("--secret-key" | "--key-file") => {
                secret_key_path = next_non_empty_path(args, &mut idx, flag)?;
            }
            "--fleet-registry" => {
                fleet_registry_path =
                    Some(next_non_empty_path(args, &mut idx, "--fleet-registry")?);
            }
            "--alpn" => {
                let raw = next_flag_value(args, &mut idx, "--alpn")?;
                if raw != RESCUE_ALPN_STR {
                    return Err(RescueError::InvalidRequest {
                        reason: format!("unsupported --alpn '{raw}': expected '{RESCUE_ALPN_STR}'"),
                    });
                }
            }
            "--transport-policy" => {
                let raw = next_flag_value(args, &mut idx, "--transport-policy")?;
                if raw != RESCUE_TRANSPORT_POLICY_IROH_ONLY {
                    return Err(RescueError::InvalidRequest {
                        reason: format!(
                            "unsupported --transport-policy '{raw}': expected '{RESCUE_TRANSPORT_POLICY_IROH_ONLY}'"
                        ),
                    });
                }
            }
            "--udp-port" => {
                let raw = next_flag_value(args, &mut idx, "--udp-port")?;
                let parsed = raw
                    .parse::<u16>()
                    .map_err(|err| RescueError::InvalidRequest {
                        reason: format!("invalid --udp-port '{raw}': {err}"),
                    })?;
                udp_port_arg = Some(validate_udp_port(parsed, "--udp-port")?);
            }
            "--bind-addr" => {
                let raw = next_flag_value(args, &mut idx, "--bind-addr")?;
                bind_addr_arg = Some(parse_bind_addr_arg(&raw)?);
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

    let bind_addr = resolve_bind_addr(bind_addr_arg, udp_port_arg)?;
    let _permits = server_config.validate()?;
    Ok(CliAction::Serve(Box::new(DaemonCliConfig {
        allowlist_path,
        secret_key_path,
        fleet_registry_path,
        bind_addr,
        host_config,
        server_config,
    })))
}

fn parse_probe_args(args: &[String]) -> Result<CliAction, RescueError> {
    let mut target_endpoint_id: Option<EndpointId> = None;
    let mut direct_addr: Option<SocketAddr> = None;
    let mut key_file: Option<PathBuf> = None;
    let mut alpn = RESCUE_ALPN_STR.to_owned();
    let mut timeout_secs = DEFAULT_PROBE_TIMEOUT_SECS;
    let mut json = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" | "help" => return Ok(CliAction::Help),
            "--endpoint-id" => {
                let raw = next_flag_value(args, &mut idx, "--endpoint-id")?;
                target_endpoint_id = Some(parse_target_endpoint_id(&raw)?);
            }
            "--direct-addr" => {
                let raw = next_flag_value(args, &mut idx, "--direct-addr")?;
                let parsed =
                    raw.parse::<SocketAddr>()
                        .map_err(|err| RescueError::InvalidRequest {
                            reason: format!("invalid --direct-addr '{raw}': {err}"),
                        })?;
                direct_addr = Some(validate_direct_addr(parsed)?);
            }
            flag @ ("--key-file" | "--secret-key") => {
                key_file = Some(next_non_empty_path(args, &mut idx, flag)?);
            }
            "--alpn" => {
                let raw = next_flag_value(args, &mut idx, "--alpn")?;
                if raw != RESCUE_ALPN_STR {
                    return Err(RescueError::InvalidRequest {
                        reason: format!("unsupported --alpn '{raw}': expected '{RESCUE_ALPN_STR}'"),
                    });
                }
                alpn = raw;
            }
            "--timeout-secs" => {
                let raw = next_flag_value(args, &mut idx, "--timeout-secs")?;
                let parsed = raw
                    .parse::<u64>()
                    .map_err(|err| RescueError::InvalidRequest {
                        reason: format!("invalid --timeout-secs '{raw}': {err}"),
                    })?;
                if parsed == 0 || parsed > MAX_PROBE_TIMEOUT_SECS {
                    return Err(RescueError::InvalidBounds {
                        reason: format!(
                            "invalid --timeout-secs {parsed}: must be in [1, {MAX_PROBE_TIMEOUT_SECS}]"
                        ),
                    });
                }
                timeout_secs = parsed;
            }
            "--json" => {
                json = true;
            }
            other => {
                return Err(RescueError::InvalidRequest {
                    reason: format!("unexpected probe argument '{other}'"),
                });
            }
        }
        idx = idx.saturating_add(1);
    }

    let Some(target_endpoint_id) = target_endpoint_id else {
        return Err(RescueError::InvalidRequest {
            reason: "probe requires --endpoint-id <64-hex>".to_owned(),
        });
    };
    let Some(direct_addr) = direct_addr else {
        return Err(RescueError::InvalidRequest {
            reason: "probe requires --direct-addr <ip:port>".to_owned(),
        });
    };
    let Some(key_file) = key_file else {
        return Err(RescueError::InvalidRequest {
            reason: "probe requires --key-file <path>".to_owned(),
        });
    };

    let probe = RescueProbeConfig {
        target_endpoint_id,
        direct_addr,
        key_file,
        alpn,
        timeout: Duration::from_secs(timeout_secs),
    };
    probe.validate()?;
    Ok(CliAction::Probe(Box::new(ProbeCliConfig { probe, json })))
}

fn parse_cli_args(args: &[String]) -> Result<CliAction, RescueError> {
    match args.first().map(String::as_str) {
        Some("-h" | "--help" | "help") => Ok(CliAction::Help),
        Some("keygen") => parse_keygen_args(args.get(1..).unwrap_or(&[])),
        Some("probe") => parse_probe_args(args.get(1..).unwrap_or(&[])),
        Some("rescue-serve") => parse_serve_args(args.get(1..).unwrap_or(&[])),
        _ => parse_serve_args(args),
    }
}

fn verify_startup_files(
    config: &DaemonCliConfig,
) -> Result<(BTreeSet<EndpointId>, SecretKey), RescueError> {
    if let Some(fleet_registry_path) = &config.fleet_registry_path {
        let _registry_bytes =
            read_regular_bytes_bounded(fleet_registry_path, MAX_FLEET_MANIFEST_BYTES)?;
    }
    let allowed_peers = load_allowlist_from_file(&config.allowlist_path)?;
    let secret_key = load_secret_key_from_file(&config.secret_key_path)?;
    Ok((allowed_peers, secret_key))
}

async fn run_daemon(config: DaemonCliConfig) -> Result<(), RescueError> {
    let (allowed_peers, secret_key) = verify_startup_files(&config)?;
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
        "onixos-rescue listening on {} (endpoint_id={endpoint_id}, alpn={RESCUE_ALPN_STR})",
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

    match action {
        CliAction::Help => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        CliAction::Keygen(cfg) => match generate_and_write_secret_key(&cfg.out_path, cfg.force) {
            Ok(endpoint_id) => {
                println!("{endpoint_id}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("onixos-rescue: {err}");
                ExitCode::FAILURE
            }
        },
        CliAction::Probe(cfg) => {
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
            match runtime.block_on(execute_rescue_probe(&cfg.probe)) {
                Ok(report) => {
                    if cfg.json {
                        match serde_json::to_string_pretty(&report) {
                            Ok(serialized) => println!("{serialized}"),
                            Err(err) => {
                                eprintln!("onixos-rescue: failed to serialize probe report: {err}");
                                return ExitCode::FAILURE;
                            }
                        }
                    } else {
                        let blessed = report
                            .blessed_generation
                            .as_ref()
                            .map_or("none", |state| state.generation.as_str());
                        println!(
                            "status={} target_endpoint_id={} direct_addr={} rtt_ms={} current_system={} blessed_generation={blessed}",
                            report.status,
                            report.target_endpoint_id,
                            report.direct_addr,
                            report.rtt_ms,
                            report.current_system
                        );
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    if cfg.json {
                        let err_report = build_probe_error_report(
                            cfg.probe.target_endpoint_id,
                            cfg.probe.direct_addr,
                            &err,
                        );
                        if let Ok(serialized) = serde_json::to_string_pretty(&err_report) {
                            println!("{serialized}");
                        }
                    }
                    eprintln!("onixos-rescue: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Serve(config) => {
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
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::net::Ipv6Addr;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    use onixos_rescue::{
        DEFAULT_BLESSED_GENERATION_PATH, DEFAULT_BOOT_ENTRIES_DIR, DEFAULT_CURRENT_SYSTEM_PATH,
        DEFAULT_GC_LOCK_PATH, DEFAULT_GRUB_CFG_PATH, DEFAULT_ROLLBACK_ATTEMPTS_PATH,
        DEFAULT_SYSTEM_PROFILES_DIR, RESCUE_ALLOWLIST_V1_SCHEMA,
    };

    use super::*;

    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    struct ScopedDir(PathBuf);

    impl ScopedDir {
        fn new(tag: &str) -> Result<Self, RescueError> {
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "onixos-rescue-cli-{tag}-{}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&path).map_err(|err| RescueError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            })?;
            Ok(Self(path))
        }
    }

    impl Drop for ScopedDir {
        fn drop(&mut self) {
            let _removed = fs::remove_dir_all(&self.0);
        }
    }

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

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
        assert_eq!(cfg.fleet_registry_path, None);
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

    #[test]
    fn cli_parser_accepts_rescue_serve_systemd_invocations() -> Result<(), RescueError> {
        let CliAction::Serve(bare_ip_cfg) = parse_cli_args(&argv(&[
            "rescue-serve",
            "--alpn",
            "/onix/rescue/1",
            "--udp-port",
            "9429",
            "--fleet-registry",
            "/var/lib/onixos-rescue/etc/iroh-fleet.json",
            "--allowlist",
            "/var/lib/onixos-rescue/etc/allowlist.json",
            "--key-file",
            "/var/lib/onixos-rescue/state/iroh-secret.key",
            "--transport-policy",
            "iroh_only",
            "--bind-addr",
            "192.168.1.52",
        ]))?
        else {
            return Err(RescueError::InvalidRequest {
                reason: "expected Serve action".to_owned(),
            });
        };
        assert_eq!(
            bare_ip_cfg.bind_addr,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 52)), 9429)
        );
        assert_eq!(
            bare_ip_cfg.fleet_registry_path,
            Some(PathBuf::from("/var/lib/onixos-rescue/etc/iroh-fleet.json"))
        );
        assert_eq!(
            bare_ip_cfg.allowlist_path,
            PathBuf::from("/var/lib/onixos-rescue/etc/allowlist.json")
        );
        assert_eq!(
            bare_ip_cfg.secret_key_path,
            PathBuf::from("/var/lib/onixos-rescue/state/iroh-secret.key")
        );

        let CliAction::Serve(sock_cfg) = parse_cli_args(&argv(&[
            "rescue-serve",
            "--alpn",
            "/onix/rescue/1",
            "--udp-port",
            "9431",
            "--fleet-registry",
            "/var/lib/onixos-rescue/etc/iroh-fleet.json",
            "--allowlist",
            "/var/lib/onixos-rescue/etc/allowlist.json",
            "--key-file",
            "/var/lib/onixos-rescue/state/iroh-secret.key",
            "--transport-policy",
            "iroh_only",
            "--bind-addr",
            "192.168.1.52:9431",
        ]))?
        else {
            return Err(RescueError::InvalidRequest {
                reason: "expected Serve action".to_owned(),
            });
        };
        assert_eq!(
            sock_cfg.bind_addr,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 52)), 9431)
        );

        let CliAction::Serve(no_bind_cfg) = parse_cli_args(&argv(&[
            "rescue-serve",
            "--alpn",
            "/onix/rescue/1",
            "--udp-port",
            "9435",
            "--fleet-registry",
            "/var/lib/onixos-rescue/etc/iroh-fleet.json",
            "--allowlist",
            "/var/lib/onixos-rescue/etc/allowlist.json",
            "--key-file",
            "/var/lib/onixos-rescue/state/iroh-secret.key",
            "--transport-policy",
            "iroh_only",
        ]))?
        else {
            return Err(RescueError::InvalidRequest {
                reason: "expected Serve action".to_owned(),
            });
        };
        assert_eq!(
            no_bind_cfg.bind_addr,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9435)
        );

        let CliAction::Serve(v6_cfg) = parse_cli_args(&argv(&[
            "rescue-serve",
            "--bind-addr",
            "::1",
            "--udp-port",
            "9440",
        ]))?
        else {
            return Err(RescueError::InvalidRequest {
                reason: "expected Serve action".to_owned(),
            });
        };
        assert_eq!(
            v6_cfg.bind_addr,
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 9440)
        );
        Ok(())
    }

    #[test]
    fn cli_parser_rejects_bad_alpn_policy_ports_and_mismatches_fail_closed() {
        assert!(parse_cli_args(&argv(&["rescue-serve", "--alpn", "/onix/rescue/2"])).is_err());
        assert!(
            parse_cli_args(&argv(&[
                "rescue-serve",
                "--transport-policy",
                "http_fallback"
            ]))
            .is_err()
        );
        assert!(parse_cli_args(&argv(&["rescue-serve", "--udp-port", "0"])).is_err());
        assert!(parse_cli_args(&argv(&["rescue-serve", "--udp-port", "7782"])).is_err());
        assert!(parse_cli_args(&argv(&["rescue-serve", "--bind-addr", "127.0.0.1:0"])).is_err());
        assert!(parse_cli_args(&argv(&["rescue-serve", "--bind-addr", "127.0.0.1:7782"])).is_err());
        assert!(
            parse_cli_args(&argv(&[
                "rescue-serve",
                "--bind-addr",
                "192.168.1.52:9429",
                "--udp-port",
                "9430",
            ]))
            .is_err()
        );
        assert!(
            parse_cli_args(&argv(&[
                "rescue-serve",
                "--udp-port",
                "9430",
                "--bind-addr",
                "192.168.1.52:9429",
            ]))
            .is_err()
        );
        assert!(parse_cli_args(&argv(&["rescue-serve", "--fleet-registry", ""])).is_err());
        assert!(parse_cli_args(&argv(&["rescue-serve", "--key-file", ""])).is_err());
        assert!(parse_cli_args(&argv(&["rescue-serve", "--allowlist", ""])).is_err());
    }

    #[test]
    fn cli_parser_handles_keygen_subcommand() -> Result<(), RescueError> {
        assert_eq!(
            parse_cli_args(&argv(&[
                "keygen",
                "--out",
                "/var/lib/onixos-rescue/state/key"
            ]))?,
            CliAction::Keygen(KeygenCliConfig {
                out_path: PathBuf::from("/var/lib/onixos-rescue/state/key"),
                force: false,
            })
        );
        assert_eq!(
            parse_cli_args(&argv(&[
                "keygen",
                "--force",
                "--out",
                "/var/lib/onixos-rescue/state/key",
            ]))?,
            CliAction::Keygen(KeygenCliConfig {
                out_path: PathBuf::from("/var/lib/onixos-rescue/state/key"),
                force: true,
            })
        );
        assert_eq!(
            parse_cli_args(&argv(&["keygen", "--help"]))?,
            CliAction::Help
        );
        assert!(parse_cli_args(&argv(&["keygen"])).is_err());
        assert!(parse_cli_args(&argv(&["keygen", "--out", ""])).is_err());
        assert!(
            parse_cli_args(&argv(&["keygen", "--out", "/tmp/k", "--udp-port", "9429"])).is_err()
        );
        Ok(())
    }

    #[test]
    fn startup_verification_loads_v1_allowlist_and_enforces_symlink_safe_fleet_registry()
    -> Result<(), RescueError> {
        let dir = ScopedDir::new("startup")?;
        let key_path = dir.0.join("iroh-secret.key");
        let generated_id = generate_and_write_secret_key(&key_path, false)?;

        let allowlist_path = dir.0.join("allowlist.json");
        let v1_json = format!(
            r#"{{
  "schema": "{RESCUE_ALLOWLIST_V1_SCHEMA}",
  "host": "aspen1",
  "alpn": "{RESCUE_ALPN_STR}",
  "udp_port": 9429,
  "transport_policy": "{RESCUE_TRANSPORT_POLICY_IROH_ONLY}",
  "unauthenticated_http_forbidden": true,
  "allowed_endpoint_ids": ["{generated_id}"],
  "source_binary": "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-onixos-rescue/bin/onixos-rescue",
  "binary_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "fleet_registry_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "synced_at_utc": "2026-12-20T12:00:00Z"
}}"#
        );
        fs::write(&allowlist_path, v1_json).map_err(|err| RescueError::Io {
            path: allowlist_path.display().to_string(),
            detail: err.to_string(),
        })?;

        let fleet_registry_path = dir.0.join("iroh-fleet.json");
        fs::write(&fleet_registry_path, r#"{"schema":"onix.iroh-fleet.v1"}"#).map_err(|err| {
            RescueError::Io {
                path: fleet_registry_path.display().to_string(),
                detail: err.to_string(),
            }
        })?;

        let symlink_registry = dir.0.join("iroh-fleet-link.json");
        let status = Command::new("ln")
            .arg("-s")
            .arg(&fleet_registry_path)
            .arg(&symlink_registry)
            .status()
            .map_err(|err| RescueError::Io {
                path: symlink_registry.display().to_string(),
                detail: err.to_string(),
            })?;
        assert!(status.success());

        let CliAction::Serve(valid_cfg) = parse_cli_args(&argv(&[
            "rescue-serve",
            "--alpn",
            RESCUE_ALPN_STR,
            "--udp-port",
            "9429",
            "--fleet-registry",
            fleet_registry_path.to_str().unwrap_or(""),
            "--allowlist",
            allowlist_path.to_str().unwrap_or(""),
            "--key-file",
            key_path.to_str().unwrap_or(""),
            "--transport-policy",
            RESCUE_TRANSPORT_POLICY_IROH_ONLY,
        ]))?
        else {
            return Err(RescueError::InvalidRequest {
                reason: "expected Serve action".to_owned(),
            });
        };
        let (allowed_peers, loaded_key) = verify_startup_files(&valid_cfg)?;
        assert_eq!(loaded_key.public(), generated_id);
        assert!(allowed_peers.contains(&generated_id));

        let mut symlink_cfg = (*valid_cfg).clone();
        symlink_cfg.fleet_registry_path = Some(symlink_registry);
        assert!(matches!(
            verify_startup_files(&symlink_cfg),
            Err(RescueError::SymlinkRejected { .. })
        ));

        let mut missing_cfg = *valid_cfg;
        missing_cfg.fleet_registry_path = Some(dir.0.join("missing-fleet.json"));
        assert!(matches!(
            verify_startup_files(&missing_cfg),
            Err(RescueError::Io { .. })
        ));
        Ok(())
    }

    #[test]
    fn cli_parser_handles_probe_subcommand_and_rejects_invalid_flags_fail_closed()
    -> Result<(), RescueError> {
        let target_id = SecretKey::from_bytes(&[77u8; 32]).public();
        let target_hex = target_id.to_string();

        let CliAction::Probe(cfg) = parse_cli_args(&argv(&[
            "probe",
            "--endpoint-id",
            &target_hex,
            "--direct-addr",
            "192.168.1.52:9429",
            "--key-file",
            "/var/lib/onixos-rescue/caller.key",
            "--alpn",
            "/onix/rescue/1",
            "--timeout-secs",
            "15",
            "--json",
        ]))?
        else {
            return Err(RescueError::InvalidRequest {
                reason: "expected Probe action".to_owned(),
            });
        };
        assert_eq!(cfg.probe.target_endpoint_id, target_id);
        assert_eq!(
            cfg.probe.direct_addr,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 52)), 9429)
        );
        assert_eq!(
            cfg.probe.key_file,
            PathBuf::from("/var/lib/onixos-rescue/caller.key")
        );
        assert_eq!(cfg.probe.alpn, RESCUE_ALPN_STR);
        assert_eq!(cfg.probe.timeout, Duration::from_secs(15));
        assert!(cfg.json);

        // Default ALPN, default timeout, non-json.
        let CliAction::Probe(default_cfg) = parse_cli_args(&argv(&[
            "probe",
            "--endpoint-id",
            &target_hex,
            "--direct-addr",
            "[::1]:9429",
            "--key-file",
            "/var/lib/onixos-rescue/caller.key",
        ]))?
        else {
            return Err(RescueError::InvalidRequest {
                reason: "expected Probe action".to_owned(),
            });
        };
        assert_eq!(
            default_cfg.probe.timeout,
            Duration::from_secs(DEFAULT_PROBE_TIMEOUT_SECS)
        );
        assert!(!default_cfg.json);
        assert_eq!(
            parse_cli_args(&argv(&["probe", "--help"]))?,
            CliAction::Help
        );

        // Fail-closed rejections.
        assert!(parse_cli_args(&argv(&["probe"])).is_err());
        assert!(
            parse_cli_args(&argv(&[
                "probe",
                "--endpoint-id",
                &target_hex.to_ascii_uppercase(),
                "--direct-addr",
                "127.0.0.1:9429",
                "--key-file",
                "/tmp/key",
            ]))
            .is_err()
        );
        assert!(
            parse_cli_args(&argv(&[
                "probe",
                "--endpoint-id",
                &target_hex,
                "--direct-addr",
                "127.0.0.1:7782",
                "--key-file",
                "/tmp/key",
            ]))
            .is_err()
        );
        assert!(
            parse_cli_args(&argv(&[
                "probe",
                "--endpoint-id",
                &target_hex,
                "--direct-addr",
                "0.0.0.0:9429",
                "--key-file",
                "/tmp/key",
            ]))
            .is_err()
        );
        assert!(
            parse_cli_args(&argv(&[
                "probe",
                "--endpoint-id",
                &target_hex,
                "--direct-addr",
                "127.0.0.1:9429",
                "--key-file",
                "/tmp/key",
                "--alpn",
                "/onix/rescue/2",
            ]))
            .is_err()
        );
        assert!(
            parse_cli_args(&argv(&[
                "probe",
                "--endpoint-id",
                &target_hex,
                "--direct-addr",
                "127.0.0.1:9429",
                "--key-file",
                "/tmp/key",
                "--timeout-secs",
                "0",
            ]))
            .is_err()
        );
        assert!(
            parse_cli_args(&argv(&[
                "probe",
                "--endpoint-id",
                &target_hex,
                "--direct-addr",
                "127.0.0.1:9429",
                "--key-file",
                "/tmp/key",
                "--timeout-secs",
                "301",
            ]))
            .is_err()
        );
        assert!(
            parse_cli_args(&argv(&[
                "probe",
                "--endpoint-id",
                &target_hex,
                "--direct-addr",
                "127.0.0.1:9429",
                "--key-file",
                "/tmp/key",
                "--bogus",
            ]))
            .is_err()
        );
        Ok(())
    }
}
