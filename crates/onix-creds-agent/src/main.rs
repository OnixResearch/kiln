//! CLI entrypoint for `onix-creds-agent`.
//!
//! Subcommands:
//! - `onix-creds-agent serve --config <file> --socket <path> --key-file <path>`
//! - `onix-creds-agent check-config --config <file>`

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use onix_creds_agent::client::{DEFAULT_UPSTREAM_TIMEOUT, KilnSecretClient, SystemClock};
use onix_creds_agent::core::cache::{SealingKey, SecretBytes};
use onix_creds_agent::core::mapping::AgentConfig;
use onix_creds_agent::socket::{ProcfsCgroupResolver, SocketServerConfig};
use tracing_subscriber::EnvFilter;
use zeroize::Zeroize;

const USAGE: &str = "\
onix-creds-agent — Systemd AF_UNIX credential socket daemon for OnixOS

USAGE:
  onix-creds-agent serve --config <file> --socket <path> --key-file <path>
  onix-creds-agent check-config --config <file>
  onix-creds-agent --help
  onix-creds-agent --version
";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Serve {
        config: PathBuf,
        socket: PathBuf,
        key_file: PathBuf,
    },
    CheckConfig {
        config: PathBuf,
    },
    Help,
    Version,
}

fn parse_cli_args<I, S>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut iter = args.into_iter().map(Into::into);
    let _bin = iter.next();

    let Some(subcommand) = iter.next() else {
        return Err(String::from(
            "missing subcommand (expected 'serve' or 'check-config')",
        ));
    };

    match subcommand.as_str() {
        "-h" | "--help" => Ok(Command::Help),
        "-V" | "--version" => Ok(Command::Version),
        "check-config" => {
            let mut config: Option<PathBuf> = None;
            while let Some(arg) = iter.next() {
                match arg.as_str() {
                    "--config" => {
                        let val = iter
                            .next()
                            .ok_or_else(|| String::from("--config requires a file path"))?;
                        config = Some(PathBuf::from(val));
                    }
                    "-h" | "--help" => return Ok(Command::Help),
                    other => return Err(format!("unknown argument for check-config: '{other}'")),
                }
            }
            let config = config.ok_or_else(|| String::from("missing required flag --config"))?;
            Ok(Command::CheckConfig { config })
        }
        "serve" => {
            let mut config: Option<PathBuf> = None;
            let mut socket: Option<PathBuf> = None;
            let mut key_file: Option<PathBuf> = None;
            while let Some(arg) = iter.next() {
                match arg.as_str() {
                    "--config" => {
                        let val = iter
                            .next()
                            .ok_or_else(|| String::from("--config requires a file path"))?;
                        config = Some(PathBuf::from(val));
                    }
                    "--socket" => {
                        let val = iter
                            .next()
                            .ok_or_else(|| String::from("--socket requires a path"))?;
                        socket = Some(PathBuf::from(val));
                    }
                    "--key-file" => {
                        let val = iter
                            .next()
                            .ok_or_else(|| String::from("--key-file requires a file path"))?;
                        key_file = Some(PathBuf::from(val));
                    }
                    "-h" | "--help" => return Ok(Command::Help),
                    other => return Err(format!("unknown argument for serve: '{other}'")),
                }
            }
            let config = config.ok_or_else(|| String::from("missing required flag --config"))?;
            let socket = socket.ok_or_else(|| String::from("missing required flag --socket"))?;
            let key_file =
                key_file.ok_or_else(|| String::from("missing required flag --key-file"))?;
            Ok(Command::Serve {
                config,
                socket,
                key_file,
            })
        }
        other => Err(format!(
            "unknown subcommand '{other}' (expected 'serve' or 'check-config')"
        )),
    }
}

fn load_config(path: &Path) -> Result<AgentConfig, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|err| format!("failed to read config '{}': {err}", path.display()))?;
    AgentConfig::from_json_str(&raw).map_err(|err| format!("invalid config: {err}"))
}

fn load_sealing_key(path: &Path) -> Result<SealingKey, String> {
    let mut raw = std::fs::read(path)
        .map_err(|err| format!("failed to read key file '{}': {err}", path.display()))?;
    let parsed = SealingKey::from_raw_or_hex(&raw)
        .map_err(|err| format!("invalid sealing key '{}': {err}", path.display()));
    raw.zeroize();
    parsed
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

#[cfg(target_os = "linux")]
async fn run_serve(
    config_path: PathBuf,
    socket_path: PathBuf,
    key_file: PathBuf,
) -> Result<(), String> {
    use onix_creds_agent::socket::CredentialSocketServer;
    use tokio::sync::watch;

    let agent_config = load_config(&config_path)?;
    let sealing_key = load_sealing_key(&key_file)?;
    let bearer_token = std::env::var("ONIX_CREDS_BEARER_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| SecretBytes::new(s.into_bytes()));

    let client = KilnSecretClient::with_options(
        agent_config.machine_name.clone(),
        agent_config.kiln_endpoints.clone(),
        agent_config.cache_path.clone(),
        sealing_key,
        Arc::new(SystemClock),
        DEFAULT_UPSTREAM_TIMEOUT,
        bearer_token,
    )
    .map_err(|err| format!("failed to initialize KilnSecretClient: {err}"))?;

    let server_cfg = SocketServerConfig::new(socket_path);
    let server = CredentialSocketServer::bind(
        server_cfg,
        Arc::new(agent_config),
        Arc::new(client),
        Arc::new(ProcfsCgroupResolver),
    )
    .map_err(|err| format!("failed to bind credential socket: {err}"))?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = shutdown_tx.send(true);
    });

    server
        .serve_until_shutdown(shutdown_rx)
        .await
        .map_err(|err| format!("credential socket server exited with error: {err}"))
}

#[cfg(not(target_os = "linux"))]
async fn run_serve(
    _config_path: PathBuf,
    _socket_path: PathBuf,
    _key_file: PathBuf,
) -> Result<(), String> {
    Err(String::from(
        "onix-creds-agent serve requires Linux AF_UNIX systemd credentials support",
    ))
}

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();

    let cmd = match parse_cli_args(std::env::args()) {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("error: {err}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };

    match cmd {
        Command::Help => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Command::Version => {
            println!("onix-creds-agent {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Command::CheckConfig { config } => match load_config(&config) {
            Ok(cfg) => {
                println!(
                    "config OK: machine={} endpoints={} mappings={}",
                    cfg.machine_name,
                    cfg.kiln_endpoints.len(),
                    cfg.mappings.len()
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        Command::Serve {
            config,
            socket,
            key_file,
        } => match run_serve(config, socket, key_file).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_serve_and_check_config_args() {
        let serve = parse_cli_args([
            "onix-creds-agent",
            "serve",
            "--config",
            "/etc/onix-creds/config.json",
            "--socket",
            "/run/onix-creds/socket",
            "--key-file",
            "/etc/onix-creds/sealing.key",
        ]);
        assert_eq!(
            serve,
            Ok(Command::Serve {
                config: PathBuf::from("/etc/onix-creds/config.json"),
                socket: PathBuf::from("/run/onix-creds/socket"),
                key_file: PathBuf::from("/etc/onix-creds/sealing.key"),
            })
        );

        let check = parse_cli_args([
            "onix-creds-agent",
            "check-config",
            "--config",
            "/etc/onix-creds/config.json",
        ]);
        assert_eq!(
            check,
            Ok(Command::CheckConfig {
                config: PathBuf::from("/etc/onix-creds/config.json"),
            })
        );

        assert!(parse_cli_args(["onix-creds-agent"]).is_err());
        assert!(parse_cli_args(["onix-creds-agent", "serve", "--config", "a"]).is_err());
    }
}
