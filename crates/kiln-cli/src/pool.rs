//! Operator CLI & live Iroh daemon entrypoint for the Zero-Trust P2P Nix/Mantle Builder Pool (`kiln pool`).
//!
//! Supports:
//! - `kiln pool daemon [options]`
//! - `kiln pool status [--socket PATH | --state PATH] [--json]`
//! - `kiln pool probe [--socket PATH] [--json]`
//! - `kiln pool dispatch --drv-path PATH [--drv-hash HEX] [--input-file PATH] [--output-file PATH] [--socket PATH] [--json]`
//! - `kiln pool link create|redeem|revoke ...`
//! - `kiln pool quarantine list [--socket PATH | --state PATH] [--json]`
//!
//! Talks to a running pool daemon over a Unix domain socket (default
//! `/run/p2p-builder-pool/socket`) or operates directly on a local JSON state file
//! when `--state PATH` is supplied.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{IpAddr, Shutdown};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kiln_adapter_iroh::{
    DaemonBuildDispatchReport, P2pPoolAdmissionMode, P2pPoolDaemonConfig, P2pPoolExecutorKind,
    P2pPoolLendConfig, PeerCliSpec, run_p2p_pool_daemon_blocking,
};
use serde::{Deserialize, Serialize};

pub(crate) const DEFAULT_POOL_SOCKET: &str = "/run/p2p-builder-pool/socket";
pub(crate) const LINK_CODE_PREFIX: &str = "kiln-pool-link-v1:";
pub(crate) const DEVICE_LINK_CODE_TTL_SECS: u64 = 600;
const LINK_CODE_DOMAIN: &[u8] = b"kiln.p2p-builder-pool.device-link-code.v1";

const SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(30);
const DISPATCH_SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_SOCKET_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DISPATCH_INPUT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_STATE_FILE_BYTES: u64 = 4 * 1024 * 1024;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub(crate) const USAGE: &str = "\
usage: kiln pool [--socket PATH] <daemon|status|probe|dispatch|link|quarantine> [options]

subcommands:
  daemon [--socket PATH] [--group GROUP] [--pool NAME] [--builder-id ID] [--owner-id ID]
         [--admission-mode quorum|trusted-fleet|replay-verified] [--quorum-min-builders N]
         [--relay URL] [--bind-addr IP] [--listen-port PORT] [--peer-port PORT]
         [--iroh-secret-key PATH] [--executor auto|mantle|nix] [--mantle-bin PATH]
         [--nix-store-bin PATH] [--state-dir DIR]
         [--peers-file PATH] [--peer ENDPOINT_ID@IP:PORT]... [--trusted-builder-key KEY]...
         [--lend --cpus N --memory SIZE --jobs N] [--speed-milli N]
      run the live Iroh QUIC P2P builder-pool daemon serving both mantle-p2p-hook and kiln pool RPCs
  status [--socket PATH | --state PATH] [--json]
      query local Iroh endpoint, active peers, quarantined builders, lending caps, and credit ledger
  probe [--socket PATH] [--json]
      immediately probe all configured Iroh peers and return refreshed pool status
  dispatch --drv-path PATH [--drv-hash HEX] [--input-file PATH] [--output-file PATH] [--socket PATH] [--json]
      dispatch a Mantle (.ncl) or Nix (.drv) build over Iroh QUIC and verify quorum agreement
  link create --member ID --device KEY [--socket PATH | --state PATH] [--json]
      issue a single-use 10-minute device enrollment link code (no key copying)
  link redeem --code TOKEN --device KEY [--socket PATH | --state PATH] [--json]
      redeem a single-use device enrollment link code for a new device key
  link revoke --member ID [--device KEY] [--socket PATH | --state PATH] [--json]
      revoke a single device key or an entire member principal
  quarantine list [--socket PATH | --state PATH] [--json]
      list builders quarantined for bit-for-bit equivocation";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PoolOutcome {
    pub(crate) exit_code: i32,
    pub(crate) stdout: Option<String>,
    pub(crate) stderr: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PoolTarget {
    Socket(PathBuf),
    StateFile(PathBuf),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PoolAction {
    Help,
    Daemon(Box<P2pPoolDaemonConfig>),
    Status {
        target: PoolTarget,
        is_json: bool,
    },
    Probe {
        socket: PathBuf,
        is_json: bool,
    },
    Dispatch {
        drv_path: String,
        drv_hash: Option<String>,
        input_file: Option<PathBuf>,
        output_file: Option<PathBuf>,
        socket: PathBuf,
        is_json: bool,
    },
    LinkCreate {
        member_id: String,
        device_key: String,
        target: PoolTarget,
        is_json: bool,
    },
    LinkRedeem {
        code: String,
        device_key: String,
        target: PoolTarget,
        is_json: bool,
    },
    LinkRevoke {
        member_id: String,
        device_key: Option<String>,
        target: PoolTarget,
        is_json: bool,
    },
    QuarantineList {
        target: PoolTarget,
        is_json: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ParseError {
    Usage(String),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum PoolSocketRequest {
    PoolStatus,
    ProbePeers,
    LinkCreate {
        member_id: String,
        device_key: String,
    },
    LinkRedeem {
        code: String,
        device_key: String,
    },
    LinkRevoke {
        member_id: String,
        device_key: Option<String>,
    },
    QuarantineList,
    BuildDispatch {
        drv_hash: String,
        drv_path: String,
        #[serde(default)]
        nar_input_bytes: Vec<u8>,
        #[serde(default)]
        include_nar_bytes: bool,
    },
    Shutdown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct LendingCapReport {
    pub(crate) cpus: u16,
    pub(crate) memory_mib: u32,
    pub(crate) max_jobs: u16,
    pub(crate) systemd_cpu_quota_percent: Option<u32>,
}

impl Default for LendingCapReport {
    fn default() -> Self {
        Self {
            cpus: 4,
            memory_mib: 8_192,
            max_jobs: 1,
            systemd_cpu_quota_percent: Some(400),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct PoolPeerReport {
    pub(crate) builder_id: String,
    pub(crate) owner_id: String,
    pub(crate) endpoint_id: String,
    pub(crate) quarantined: bool,
    #[serde(default)]
    pub(crate) reachable: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct PoolStatusReport {
    pub(crate) builder_id: String,
    pub(crate) owner_id: String,
    #[serde(default)]
    pub(crate) endpoint_id: String,
    #[serde(default)]
    pub(crate) listen_addrs: Vec<String>,
    #[serde(default)]
    pub(crate) executor: String,
    pub(crate) active_peers: Vec<PoolPeerReport>,
    pub(crate) quarantined_builders: Vec<String>,
    pub(crate) lending_cap: LendingCapReport,
    pub(crate) credit_ledger: BTreeMap<String, i64>,
    #[serde(default)]
    pub(crate) active_link_codes: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct LinkCodeReport {
    pub(crate) token: String,
    pub(crate) member_id: String,
    pub(crate) issuer_device_key: String,
    pub(crate) issued_at_secs: u64,
    pub(crate) expires_at_secs: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct LinkRedeemReport {
    pub(crate) member_id: String,
    pub(crate) device_key: String,
    pub(crate) authorized: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct LinkRevokeReport {
    pub(crate) member_id: String,
    pub(crate) device_key: Option<String>,
    pub(crate) scope: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct QuarantineListReport {
    pub(crate) quarantined_builders: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum PoolSocketResponse {
    PoolStatus(PoolStatusReport),
    LinkCreated(LinkCodeReport),
    LinkRedeemed(LinkRedeemReport),
    LinkRevoked(LinkRevokeReport),
    QuarantineList(QuarantineListReport),
    BuildDispatched(DaemonBuildDispatchReport),
    ShuttingDown { shutting_down: bool },
    Error { code: String, message: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct StoredLinkCode {
    token: String,
    member_id: String,
    issuer_device_key: String,
    issued_at_secs: u64,
    expires_at_secs: u64,
    redeemed_by_device_key: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct LocalPoolState {
    pub(crate) builder_id: String,
    pub(crate) owner_id: String,
    pub(crate) lending_cap: LendingCapReport,
    pub(crate) active_peers: Vec<PoolPeerReport>,
    pub(crate) quarantined_builders: BTreeSet<String>,
    pub(crate) credit_ledger: BTreeMap<String, i64>,
    #[serde(default)]
    member_devices: BTreeMap<String, BTreeSet<String>>,
    #[serde(default)]
    revoked_members: BTreeSet<String>,
    #[serde(default)]
    revoked_devices: BTreeSet<String>,
    #[serde(default)]
    codes: BTreeMap<String, StoredLinkCode>,
}

impl Default for LocalPoolState {
    fn default() -> Self {
        Self {
            builder_id: "local-pool-node".to_owned(),
            owner_id: "local-owner".to_owned(),
            lending_cap: LendingCapReport::default(),
            active_peers: Vec::new(),
            quarantined_builders: BTreeSet::new(),
            credit_ledger: BTreeMap::new(),
            member_devices: BTreeMap::new(),
            revoked_members: BTreeSet::new(),
            revoked_devices: BTreeSet::new(),
            codes: BTreeMap::new(),
        }
    }
}

pub(crate) fn execute(
    arguments: impl Iterator<Item = String>,
    default_state_dir: Option<PathBuf>,
) -> PoolOutcome {
    let now_secs = current_unix_secs();
    execute_with_runtime_and_state_dir(arguments, now_secs, read_system_nonce, default_state_dir)
}

#[cfg(test)]
pub(crate) fn execute_with_runtime(
    arguments: impl Iterator<Item = String>,
    now_secs: u64,
    nonce_fn: fn() -> Result<[u8; 32], String>,
) -> PoolOutcome {
    execute_with_runtime_and_state_dir(arguments, now_secs, nonce_fn, None)
}

pub(crate) fn execute_with_runtime_and_state_dir(
    arguments: impl Iterator<Item = String>,
    now_secs: u64,
    nonce_fn: fn() -> Result<[u8; 32], String>,
    default_state_dir: Option<PathBuf>,
) -> PoolOutcome {
    let action = match parse_args_with_state_dir(arguments, default_state_dir) {
        Ok(action) => action,
        Err(ParseError::Usage(message)) => {
            return PoolOutcome {
                exit_code: EXIT_USAGE,
                stdout: None,
                stderr: Some(message),
            };
        }
    };

    match action {
        PoolAction::Help => PoolOutcome {
            exit_code: EXIT_OK,
            stdout: Some(USAGE.to_owned()),
            stderr: None,
        },
        PoolAction::Daemon(config) => match run_p2p_pool_daemon_blocking(*config) {
            Ok(()) => PoolOutcome {
                exit_code: EXIT_OK,
                stdout: None,
                stderr: None,
            },
            Err(message) => PoolOutcome {
                exit_code: EXIT_FAILURE,
                stdout: None,
                stderr: Some(message),
            },
        },
        PoolAction::Status { target, is_json } => {
            let result = match target {
                PoolTarget::Socket(path) => exchange_socket(&path, &PoolSocketRequest::PoolStatus),
                PoolTarget::StateFile(path) => {
                    handle_local_state(&path, &PoolSocketRequest::PoolStatus, now_secs, nonce_fn)
                }
            };
            render_response(result, is_json)
        }
        PoolAction::Probe { socket, is_json } => {
            let result = exchange_socket(&socket, &PoolSocketRequest::ProbePeers);
            render_response(result, is_json)
        }
        PoolAction::Dispatch {
            drv_path,
            drv_hash,
            input_file,
            output_file,
            socket,
            is_json,
        } => {
            let result = execute_dispatch(
                &socket,
                drv_path,
                drv_hash,
                input_file.as_deref(),
                output_file.as_deref(),
            );
            render_response(result, is_json)
        }
        PoolAction::LinkCreate {
            member_id,
            device_key,
            target,
            is_json,
        } => {
            let req = PoolSocketRequest::LinkCreate {
                member_id,
                device_key,
            };
            let result = match target {
                PoolTarget::Socket(path) => exchange_socket(&path, &req),
                PoolTarget::StateFile(path) => handle_local_state(&path, &req, now_secs, nonce_fn),
            };
            render_response(result, is_json)
        }
        PoolAction::LinkRedeem {
            code,
            device_key,
            target,
            is_json,
        } => {
            let req = PoolSocketRequest::LinkRedeem { code, device_key };
            let result = match target {
                PoolTarget::Socket(path) => exchange_socket(&path, &req),
                PoolTarget::StateFile(path) => handle_local_state(&path, &req, now_secs, nonce_fn),
            };
            render_response(result, is_json)
        }
        PoolAction::LinkRevoke {
            member_id,
            device_key,
            target,
            is_json,
        } => {
            let req = PoolSocketRequest::LinkRevoke {
                member_id,
                device_key,
            };
            let result = match target {
                PoolTarget::Socket(path) => exchange_socket(&path, &req),
                PoolTarget::StateFile(path) => handle_local_state(&path, &req, now_secs, nonce_fn),
            };
            render_response(result, is_json)
        }
        PoolAction::QuarantineList { target, is_json } => {
            let result = match target {
                PoolTarget::Socket(path) => {
                    exchange_socket(&path, &PoolSocketRequest::QuarantineList)
                }
                PoolTarget::StateFile(path) => handle_local_state(
                    &path,
                    &PoolSocketRequest::QuarantineList,
                    now_secs,
                    nonce_fn,
                ),
            };
            render_response(result, is_json)
        }
    }
}

#[cfg(test)]
pub(crate) fn parse_args(
    arguments: impl Iterator<Item = String>,
) -> Result<PoolAction, ParseError> {
    parse_args_with_state_dir(arguments, None)
}

pub(crate) fn parse_args_with_state_dir(
    arguments: impl Iterator<Item = String>,
    default_state_dir: Option<PathBuf>,
) -> Result<PoolAction, ParseError> {
    let mut args = arguments.peekable();
    let mut leading_socket: Option<PathBuf> = None;

    // Support leading `--socket=<path>` before subcommand (matching `onix-core/modules/p2p-builder-pool/default.nix`).
    while let Some(peeked) = args.peek() {
        if peeked == "--socket" || peeked.starts_with("--socket=") {
            let Some(arg) = args.next() else {
                break;
            };
            if let Some(value) = take_flag_value(&arg, "--socket", &mut args)? {
                set_unique(&mut leading_socket, PathBuf::from(value), "--socket")?;
            }
            continue;
        }
        break;
    }

    let Some(subcommand) = args.next() else {
        return Err(ParseError::Usage(USAGE.to_owned()));
    };
    match subcommand.as_str() {
        "help" | "--help" | "-h" => {
            if args.next().is_some() {
                return Err(ParseError::Usage(USAGE.to_owned()));
            }
            Ok(PoolAction::Help)
        }
        "daemon" => parse_daemon_args(args, leading_socket, default_state_dir),
        "status" => parse_status_args(args, leading_socket),
        "probe" => parse_probe_args(args, leading_socket),
        "dispatch" => parse_dispatch_args(args, leading_socket),
        "link" => parse_link_args(args, leading_socket),
        "quarantine" => parse_quarantine_args(args, leading_socket),
        other => Err(ParseError::Usage(format!(
            "unsupported kiln pool subcommand: {other}\n\n{USAGE}"
        ))),
    }
}

fn parse_daemon_args(
    mut args: impl Iterator<Item = String>,
    leading_socket: Option<PathBuf>,
    default_state_dir: Option<PathBuf>,
) -> Result<PoolAction, ParseError> {
    let mut config = P2pPoolDaemonConfig {
        state_dir: default_state_dir,
        ..P2pPoolDaemonConfig::default()
    };
    let mut socket: Option<PathBuf> = leading_socket;
    let mut state_dir_explicit: Option<PathBuf> = None;
    let mut lend_enable = false;
    let mut lend_cpus: u16 = 4;
    let mut lend_memory = "8G".to_owned();
    let mut lend_jobs: u16 = 1;

    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(PoolAction::Help);
        } else if let Some(value) = take_flag_value(&arg, "--socket", &mut args)? {
            socket = Some(PathBuf::from(value));
        } else if let Some(value) = take_flag_value(&arg, "--group", &mut args)? {
            config.group = value;
        } else if let Some(value) = take_flag_value(&arg, "--pool", &mut args)? {
            config.pool = value;
        } else if let Some(value) = take_flag_value(&arg, "--builder-id", &mut args)? {
            config.builder_id = Some(value);
        } else if let Some(value) = take_flag_value(&arg, "--owner-id", &mut args)? {
            config.owner_id = Some(value);
        } else if let Some(value) = take_flag_value(&arg, "--admission-mode", &mut args)? {
            config.admission_mode =
                P2pPoolAdmissionMode::parse(&value).map_err(ParseError::Usage)?;
        } else if let Some(value) = take_flag_value(&arg, "--quorum-min-builders", &mut args)? {
            config.quorum_min_builders = value.parse::<u8>().map_err(|err| {
                ParseError::Usage(format!("invalid --quorum-min-builders '{value}': {err}"))
            })?;
        } else if let Some(value) = take_flag_value(&arg, "--relay", &mut args)? {
            config.relay_url = Some(value);
        } else if let Some(value) = take_flag_value(&arg, "--bind-addr", &mut args)? {
            config.bind_ip = value.parse::<IpAddr>().map_err(|err| {
                ParseError::Usage(format!("invalid --bind-addr '{value}': {err}"))
            })?;
        } else if let Some(value) = take_flag_value(&arg, "--listen-port", &mut args)? {
            config.listen_port = value.parse::<u16>().map_err(|err| {
                ParseError::Usage(format!("invalid --listen-port '{value}': {err}"))
            })?;
        } else if let Some(value) = take_flag_value(&arg, "--peer-port", &mut args)? {
            config.peer_port = Some(value.parse::<u16>().map_err(|err| {
                ParseError::Usage(format!("invalid --peer-port '{value}': {err}"))
            })?);
        } else if let Some(value) = take_flag_value(&arg, "--iroh-secret-key", &mut args)? {
            config.iroh_secret_key = Some(PathBuf::from(value));
        } else if let Some(value) = take_flag_value(&arg, "--executor", &mut args)? {
            config.executor_kind = P2pPoolExecutorKind::parse(&value).map_err(ParseError::Usage)?;
        } else if let Some(value) = take_flag_value(&arg, "--mantle-bin", &mut args)? {
            config.mantle_bin = PathBuf::from(value);
        } else if let Some(value) = take_flag_value(&arg, "--nix-store-bin", &mut args)? {
            config.nix_store_bin = PathBuf::from(value);
        } else if let Some(value) = take_flag_value(&arg, "--state-dir", &mut args)? {
            set_unique(&mut state_dir_explicit, PathBuf::from(value), "--state-dir")?;
        } else if let Some(value) = take_flag_value(&arg, "--peers-file", &mut args)? {
            config.peers_file = Some(PathBuf::from(value));
        } else if let Some(value) = take_flag_value(&arg, "--peer", &mut args)? {
            let spec = PeerCliSpec::parse(&value).map_err(ParseError::Usage)?;
            config.peers.push(spec);
        } else if let Some(value) = take_flag_value(&arg, "--trusted-builder-key", &mut args)? {
            config.trusted_builder_keys.insert(value);
        } else if arg == "--lend" {
            lend_enable = true;
        } else if let Some(value) = take_flag_value(&arg, "--cpus", &mut args)? {
            lend_cpus = value
                .parse::<u16>()
                .map_err(|err| ParseError::Usage(format!("invalid --cpus '{value}': {err}")))?;
        } else if let Some(value) = take_flag_value(&arg, "--memory", &mut args)? {
            lend_memory = value;
        } else if let Some(value) = take_flag_value(&arg, "--jobs", &mut args)? {
            lend_jobs = value
                .parse::<u16>()
                .map_err(|err| ParseError::Usage(format!("invalid --jobs '{value}': {err}")))?;
        } else if let Some(value) = take_flag_value(&arg, "--speed-milli", &mut args)? {
            config.initial_speed_milli = value.parse::<u64>().map_err(|err| {
                ParseError::Usage(format!("invalid --speed-milli '{value}': {err}"))
            })?;
        } else {
            return Err(ParseError::Usage(format!(
                "unknown kiln pool daemon argument: {arg}\n\n{USAGE}"
            )));
        }
    }

    if let Some(path) = socket {
        config.socket_path = path;
    }
    if let Some(dir) = state_dir_explicit {
        config.state_dir = Some(dir);
    }
    if lend_enable {
        config.lend = Some(P2pPoolLendConfig {
            cpus: lend_cpus,
            memory: lend_memory,
            jobs: lend_jobs,
        });
    }
    config.validate().map_err(ParseError::Usage)?;
    Ok(PoolAction::Daemon(Box::new(config)))
}

fn parse_status_args(
    args: impl Iterator<Item = String>,
    leading_socket: Option<PathBuf>,
) -> Result<PoolAction, ParseError> {
    let mut socket: Option<PathBuf> = leading_socket;
    let mut state: Option<PathBuf> = None;
    let mut is_json = false;
    let mut iter = args;
    while let Some(arg) = iter.next() {
        if let Some(value) = take_flag_value(&arg, "--socket", &mut iter)? {
            set_unique(&mut socket, PathBuf::from(value), "--socket")?;
        } else if let Some(value) = take_flag_value(&arg, "--state", &mut iter)? {
            set_unique(&mut state, PathBuf::from(value), "--state")?;
        } else if arg == "--json" {
            is_json = true;
        } else if arg == "--help" || arg == "-h" {
            return Ok(PoolAction::Help);
        } else {
            return Err(ParseError::Usage(format!(
                "unknown kiln pool status argument: {arg}\n\n{USAGE}"
            )));
        }
    }
    let target = resolve_target(socket, state)?;
    Ok(PoolAction::Status { target, is_json })
}

fn parse_probe_args(
    mut args: impl Iterator<Item = String>,
    leading_socket: Option<PathBuf>,
) -> Result<PoolAction, ParseError> {
    let mut socket: Option<PathBuf> = leading_socket;
    let mut is_json = false;
    while let Some(arg) = args.next() {
        if let Some(value) = take_flag_value(&arg, "--socket", &mut args)? {
            set_unique(&mut socket, PathBuf::from(value), "--socket")?;
        } else if arg == "--json" {
            is_json = true;
        } else if arg == "--help" || arg == "-h" {
            return Ok(PoolAction::Help);
        } else {
            return Err(ParseError::Usage(format!(
                "unknown kiln pool probe argument: {arg}\n\n{USAGE}"
            )));
        }
    }
    Ok(PoolAction::Probe {
        socket: socket.unwrap_or_else(|| PathBuf::from(DEFAULT_POOL_SOCKET)),
        is_json,
    })
}

fn parse_dispatch_args(
    mut args: impl Iterator<Item = String>,
    leading_socket: Option<PathBuf>,
) -> Result<PoolAction, ParseError> {
    let mut drv_path: Option<String> = None;
    let mut drv_hash: Option<String> = None;
    let mut input_file: Option<PathBuf> = None;
    let mut output_file: Option<PathBuf> = None;
    let mut socket: Option<PathBuf> = leading_socket;
    let mut is_json = false;
    while let Some(arg) = args.next() {
        if let Some(value) = take_flag_value(&arg, "--drv-path", &mut args)? {
            set_unique(&mut drv_path, value, "--drv-path")?;
        } else if let Some(value) = take_flag_value(&arg, "--drv-hash", &mut args)? {
            set_unique(&mut drv_hash, value, "--drv-hash")?;
        } else if let Some(value) = take_flag_value(&arg, "--input-file", &mut args)? {
            set_unique(&mut input_file, PathBuf::from(value), "--input-file")?;
        } else if let Some(value) = take_flag_value(&arg, "--output-file", &mut args)? {
            set_unique(&mut output_file, PathBuf::from(value), "--output-file")?;
        } else if let Some(value) = take_flag_value(&arg, "--socket", &mut args)? {
            set_unique(&mut socket, PathBuf::from(value), "--socket")?;
        } else if arg == "--json" {
            is_json = true;
        } else if arg == "--help" || arg == "-h" {
            return Ok(PoolAction::Help);
        } else {
            return Err(ParseError::Usage(format!(
                "unknown kiln pool dispatch argument: {arg}\n\n{USAGE}"
            )));
        }
    }
    let drv_path = require_non_empty(drv_path, "--drv-path")?;
    Ok(PoolAction::Dispatch {
        drv_path,
        drv_hash,
        input_file,
        output_file,
        socket: socket.unwrap_or_else(|| PathBuf::from(DEFAULT_POOL_SOCKET)),
        is_json,
    })
}

fn parse_quarantine_args(
    mut args: impl Iterator<Item = String>,
    leading_socket: Option<PathBuf>,
) -> Result<PoolAction, ParseError> {
    let Some(verb) = args.next() else {
        return Err(ParseError::Usage(format!(
            "missing kiln pool quarantine subcommand (expected 'list')\n\n{USAGE}"
        )));
    };
    if verb == "--help" || verb == "-h" || verb == "help" {
        return Ok(PoolAction::Help);
    }
    if verb != "list" {
        return Err(ParseError::Usage(format!(
            "unsupported kiln pool quarantine subcommand: {verb} (expected 'list')\n\n{USAGE}"
        )));
    }
    let mut socket: Option<PathBuf> = leading_socket;
    let mut state: Option<PathBuf> = None;
    let mut is_json = false;
    while let Some(arg) = args.next() {
        if let Some(value) = take_flag_value(&arg, "--socket", &mut args)? {
            set_unique(&mut socket, PathBuf::from(value), "--socket")?;
        } else if let Some(value) = take_flag_value(&arg, "--state", &mut args)? {
            set_unique(&mut state, PathBuf::from(value), "--state")?;
        } else if arg == "--json" {
            is_json = true;
        } else if arg == "--help" || arg == "-h" {
            return Ok(PoolAction::Help);
        } else {
            return Err(ParseError::Usage(format!(
                "unknown kiln pool quarantine list argument: {arg}\n\n{USAGE}"
            )));
        }
    }
    let target = resolve_target(socket, state)?;
    Ok(PoolAction::QuarantineList { target, is_json })
}

fn parse_link_args(
    mut args: impl Iterator<Item = String>,
    leading_socket: Option<PathBuf>,
) -> Result<PoolAction, ParseError> {
    let Some(verb) = args.next() else {
        return Err(ParseError::Usage(format!(
            "missing kiln pool link subcommand (expected create|redeem|revoke)\n\n{USAGE}"
        )));
    };
    if verb == "--help" || verb == "-h" || verb == "help" {
        return Ok(PoolAction::Help);
    }

    let mut member: Option<String> = None;
    let mut device: Option<String> = None;
    let mut code: Option<String> = None;
    let mut socket: Option<PathBuf> = leading_socket;
    let mut state: Option<PathBuf> = None;
    let mut is_json = false;

    while let Some(arg) = args.next() {
        if let Some(value) = take_flag_value(&arg, "--member", &mut args)? {
            set_unique(&mut member, value, "--member")?;
        } else if let Some(value) = take_flag_value(&arg, "--device", &mut args)? {
            set_unique(&mut device, value, "--device")?;
        } else if let Some(value) = take_flag_value(&arg, "--code", &mut args)? {
            set_unique(&mut code, value, "--code")?;
        } else if let Some(value) = take_flag_value(&arg, "--socket", &mut args)? {
            set_unique(&mut socket, PathBuf::from(value), "--socket")?;
        } else if let Some(value) = take_flag_value(&arg, "--state", &mut args)? {
            set_unique(&mut state, PathBuf::from(value), "--state")?;
        } else if arg == "--json" {
            is_json = true;
        } else if arg == "--help" || arg == "-h" {
            return Ok(PoolAction::Help);
        } else {
            return Err(ParseError::Usage(format!(
                "unknown kiln pool link {verb} argument: {arg}\n\n{USAGE}"
            )));
        }
    }

    let target = resolve_target(socket, state)?;
    match verb.as_str() {
        "create" => {
            if code.is_some() {
                return Err(ParseError::Usage(format!(
                    "--code is not valid for kiln pool link create\n\n{USAGE}"
                )));
            }
            let member_id = require_non_empty(member, "--member")?;
            let device_key = require_non_empty(device, "--device")?;
            Ok(PoolAction::LinkCreate {
                member_id,
                device_key,
                target,
                is_json,
            })
        }
        "redeem" => {
            if member.is_some() {
                return Err(ParseError::Usage(format!(
                    "--member is not valid for kiln pool link redeem\n\n{USAGE}"
                )));
            }
            let code = require_non_empty(code, "--code")?;
            let device_key = require_non_empty(device, "--device")?;
            Ok(PoolAction::LinkRedeem {
                code,
                device_key,
                target,
                is_json,
            })
        }
        "revoke" => {
            if code.is_some() {
                return Err(ParseError::Usage(format!(
                    "--code is not valid for kiln pool link revoke\n\n{USAGE}"
                )));
            }
            let member_id = require_non_empty(member, "--member")?;
            if let Some(ref d) = device
                && d.is_empty()
            {
                return Err(ParseError::Usage("--device must not be empty".to_owned()));
            }
            Ok(PoolAction::LinkRevoke {
                member_id,
                device_key: device,
                target,
                is_json,
            })
        }
        other => Err(ParseError::Usage(format!(
            "unsupported kiln pool link subcommand: {other} (expected create|redeem|revoke)\n\n{USAGE}"
        ))),
    }
}

fn take_flag_value(
    arg: &str,
    flag: &str,
    iter: &mut impl Iterator<Item = String>,
) -> Result<Option<String>, ParseError> {
    if arg == flag {
        let value = iter
            .next()
            .ok_or_else(|| ParseError::Usage(format!("missing value for {flag}\n\n{USAGE}")))?;
        if value.is_empty() {
            return Err(ParseError::Usage(format!("{flag} value must not be empty")));
        }
        return Ok(Some(value));
    }
    if let Some(rest) = arg.strip_prefix(flag)
        && let Some(value) = rest.strip_prefix('=')
    {
        if value.is_empty() {
            return Err(ParseError::Usage(format!("{flag} value must not be empty")));
        }
        return Ok(Some(value.to_owned()));
    }
    Ok(None)
}

fn set_unique<T>(slot: &mut Option<T>, value: T, flag: &str) -> Result<(), ParseError> {
    if slot.is_some() {
        return Err(ParseError::Usage(format!("duplicate {flag} option")));
    }
    *slot = Some(value);
    Ok(())
}

fn require_non_empty(value: Option<String>, flag: &str) -> Result<String, ParseError> {
    match value {
        Some(v) if !v.is_empty() => Ok(v),
        _ => Err(ParseError::Usage(format!(
            "missing required {flag} option\n\n{USAGE}"
        ))),
    }
}

fn resolve_target(
    socket: Option<PathBuf>,
    state: Option<PathBuf>,
) -> Result<PoolTarget, ParseError> {
    match (socket, state) {
        (Some(_), Some(_)) => Err(ParseError::Usage(
            "cannot specify both --socket and --state".to_owned(),
        )),
        (Some(path), None) => Ok(PoolTarget::Socket(path)),
        (None, Some(path)) => Ok(PoolTarget::StateFile(path)),
        (None, None) => Ok(PoolTarget::Socket(PathBuf::from(DEFAULT_POOL_SOCKET))),
    }
}

fn read_bounded_file(path: &Path, max_bytes: u64, label: &str) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path)
        .map_err(|err| format!("failed to open {label} {}: {err}", path.display()))?;
    let mut raw = Vec::new();
    let limit = max_bytes.saturating_add(1);
    file.take(limit)
        .read_to_end(&mut raw)
        .map_err(|err| format!("failed to read {label} {}: {err}", path.display()))?;
    if u64::try_from(raw.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(format!(
            "{label} {} exceeds maximum size of {max_bytes} bytes",
            path.display()
        ));
    }
    Ok(raw)
}

fn execute_dispatch(
    socket_path: &Path,
    drv_path: String,
    drv_hash: Option<String>,
    input_file: Option<&Path>,
    output_file: Option<&Path>,
) -> Result<PoolSocketResponse, String> {
    let nar_input_bytes = if let Some(in_path) = input_file {
        read_bounded_file(in_path, MAX_DISPATCH_INPUT_BYTES, "--input-file")?
    } else if drv_path.ends_with(".ncl") && Path::new(&drv_path).is_file() {
        read_bounded_file(Path::new(&drv_path), MAX_DISPATCH_INPUT_BYTES, "--drv-path")?
    } else {
        Vec::new()
    };

    let resolved_hash = match drv_hash {
        Some(h) if !h.is_empty() => h,
        _ if !nar_input_bytes.is_empty() => blake3::hash(&nar_input_bytes).to_hex().to_string(),
        _ => blake3::hash(drv_path.as_bytes()).to_hex().to_string(),
    };

    let request = PoolSocketRequest::BuildDispatch {
        drv_hash: resolved_hash,
        drv_path,
        nar_input_bytes,
        include_nar_bytes: output_file.is_some(),
    };
    let mut response =
        exchange_socket_with_timeout(socket_path, &request, DISPATCH_SOCKET_IO_TIMEOUT)?;

    if let Some(out_path) = output_file
        && let PoolSocketResponse::BuildDispatched(ref mut report) = response
    {
        let nar_bytes = report
            .nar_bytes
            .take()
            .ok_or_else(|| "pool daemon did not return NAR payload for --output-file".to_owned())?;
        let computed = blake3::hash(&nar_bytes).to_hex().to_string();
        if computed != report.blake3_digest {
            return Err(format!(
                "NAR output digest mismatch before writing {}: expected {}, computed {}",
                out_path.display(),
                report.blake3_digest,
                computed
            ));
        }
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "failed to create output parent directory {}: {err}",
                    parent.display()
                )
            })?;
        }
        std::fs::write(out_path, &nar_bytes).map_err(|err| {
            format!(
                "failed to write verified NAR output {}: {err}",
                out_path.display()
            )
        })?;
    }

    Ok(response)
}

fn exchange_socket(
    socket_path: &Path,
    request: &PoolSocketRequest,
) -> Result<PoolSocketResponse, String> {
    exchange_socket_with_timeout(socket_path, request, SOCKET_IO_TIMEOUT)
}

fn exchange_socket_with_timeout(
    socket_path: &Path,
    request: &PoolSocketRequest,
    io_timeout: Duration,
) -> Result<PoolSocketResponse, String> {
    let mut stream = UnixStream::connect(socket_path).map_err(|err| {
        format!(
            "failed to connect to pool socket {}: {err}",
            socket_path.display()
        )
    })?;
    stream
        .set_read_timeout(Some(io_timeout))
        .map_err(|err| format!("failed to set socket read timeout: {err}"))?;
    stream
        .set_write_timeout(Some(io_timeout))
        .map_err(|err| format!("failed to set socket write timeout: {err}"))?;

    let mut payload = serde_json::to_vec(request)
        .map_err(|err| format!("failed to encode pool request: {err}"))?;
    payload.push(b'\n');
    stream
        .write_all(&payload)
        .map_err(|err| format!("failed to write pool request: {err}"))?;
    stream
        .flush()
        .map_err(|err| format!("failed to flush pool request: {err}"))?;
    let _ = stream.shutdown(Shutdown::Write);

    let mut raw = Vec::new();
    let limit = MAX_SOCKET_RESPONSE_BYTES.saturating_add(1);
    stream
        .take(limit)
        .read_to_end(&mut raw)
        .map_err(|err| format!("failed to read pool response: {err}"))?;
    if u64::try_from(raw.len()).unwrap_or(u64::MAX) > MAX_SOCKET_RESPONSE_BYTES {
        return Err(format!(
            "pool socket response exceeds maximum size of {MAX_SOCKET_RESPONSE_BYTES} bytes"
        ));
    }
    let text = std::str::from_utf8(&raw)
        .map_err(|_| "pool socket response is not valid UTF-8".to_owned())?
        .trim();
    if text.is_empty() {
        return Err("pool socket returned an empty response".to_owned());
    }
    serde_json::from_str(text).map_err(|err| format!("failed to decode pool response: {err}"))
}

fn handle_local_state(
    state_path: &Path,
    request: &PoolSocketRequest,
    now_secs: u64,
    nonce_fn: fn() -> Result<[u8; 32], String>,
) -> Result<PoolSocketResponse, String> {
    let mut state = load_local_state(state_path)?;
    match request {
        PoolSocketRequest::PoolStatus => Ok(PoolSocketResponse::PoolStatus(PoolStatusReport {
            builder_id: state.builder_id.clone(),
            owner_id: state.owner_id.clone(),
            endpoint_id: String::new(),
            listen_addrs: Vec::new(),
            executor: String::new(),
            active_peers: state.active_peers.clone(),
            quarantined_builders: state.quarantined_builders.iter().cloned().collect(),
            lending_cap: state.lending_cap,
            credit_ledger: state.credit_ledger.clone(),
            active_link_codes: state
                .codes
                .values()
                .filter(|c| c.redeemed_by_device_key.is_none() && now_secs <= c.expires_at_secs)
                .count(),
        })),
        PoolSocketRequest::QuarantineList => {
            Ok(PoolSocketResponse::QuarantineList(QuarantineListReport {
                quarantined_builders: state.quarantined_builders.iter().cloned().collect(),
            }))
        }
        PoolSocketRequest::LinkCreate {
            member_id,
            device_key,
        } => {
            if state.revoked_members.contains(member_id)
                || state.revoked_devices.contains(device_key)
            {
                return Ok(PoolSocketResponse::Error {
                    code: "member_revoked".to_owned(),
                    message: format!("member '{member_id}' or device '{device_key}' is revoked"),
                });
            }
            let devices = state.member_devices.entry(member_id.clone()).or_default();
            if devices.is_empty() {
                devices.insert(device_key.clone());
            } else if !devices.contains(device_key) {
                return Ok(PoolSocketResponse::Error {
                    code: "unauthorized_device".to_owned(),
                    message: format!(
                        "device '{device_key}' is not enrolled for member '{member_id}'"
                    ),
                });
            }
            let nonce = nonce_fn()?;
            let digest = derive_link_token_hex(member_id, device_key, &nonce, now_secs);
            let token = format!("{LINK_CODE_PREFIX}{digest}");
            let expires_at_secs = now_secs.saturating_add(DEVICE_LINK_CODE_TTL_SECS);
            let stored = StoredLinkCode {
                token: token.clone(),
                member_id: member_id.clone(),
                issuer_device_key: device_key.clone(),
                issued_at_secs: now_secs,
                expires_at_secs,
                redeemed_by_device_key: None,
            };
            state.codes.insert(token.clone(), stored);
            save_local_state(state_path, &state)?;
            Ok(PoolSocketResponse::LinkCreated(LinkCodeReport {
                token,
                member_id: member_id.clone(),
                issuer_device_key: device_key.clone(),
                issued_at_secs: now_secs,
                expires_at_secs,
            }))
        }
        PoolSocketRequest::LinkRedeem { code, device_key } => {
            let Some(entry) = state.codes.get_mut(code) else {
                return Ok(PoolSocketResponse::Error {
                    code: "unknown_code".to_owned(),
                    message: "device link code is unknown".to_owned(),
                });
            };
            if state.revoked_members.contains(&entry.member_id)
                || state.revoked_devices.contains(&entry.issuer_device_key)
            {
                return Ok(PoolSocketResponse::Error {
                    code: "member_revoked".to_owned(),
                    message: "member or issuing device has been revoked".to_owned(),
                });
            }
            if entry.redeemed_by_device_key.is_some() {
                return Ok(PoolSocketResponse::Error {
                    code: "already_redeemed".to_owned(),
                    message: "device link code was already redeemed".to_owned(),
                });
            }
            if now_secs > entry.expires_at_secs {
                return Ok(PoolSocketResponse::Error {
                    code: "expired".to_owned(),
                    message: "device link code has expired".to_owned(),
                });
            }
            let member_id = entry.member_id.clone();
            entry.redeemed_by_device_key = Some(device_key.clone());
            state
                .member_devices
                .entry(member_id.clone())
                .or_default()
                .insert(device_key.clone());
            save_local_state(state_path, &state)?;
            Ok(PoolSocketResponse::LinkRedeemed(LinkRedeemReport {
                member_id,
                device_key: device_key.clone(),
                authorized: true,
            }))
        }
        PoolSocketRequest::LinkRevoke {
            member_id,
            device_key,
        } => {
            let scope = if let Some(dev) = device_key {
                state.revoked_devices.insert(dev.clone());
                if let Some(devices) = state.member_devices.get_mut(member_id) {
                    devices.remove(dev);
                }
                "device".to_owned()
            } else {
                state.revoked_members.insert(member_id.clone());
                "member".to_owned()
            };
            save_local_state(state_path, &state)?;
            Ok(PoolSocketResponse::LinkRevoked(LinkRevokeReport {
                member_id: member_id.clone(),
                device_key: device_key.clone(),
                scope,
            }))
        }
        PoolSocketRequest::ProbePeers
        | PoolSocketRequest::BuildDispatch { .. }
        | PoolSocketRequest::Shutdown => Ok(PoolSocketResponse::Error {
            code: "unsupported_in_state_file_mode".to_owned(),
            message: "probe, build_dispatch, and shutdown require a live kiln pool daemon socket"
                .to_owned(),
        }),
    }
}

fn load_local_state(path: &Path) -> Result<LocalPoolState, String> {
    if !path.exists() {
        return Ok(LocalPoolState::default());
    }
    let file = std::fs::File::open(path)
        .map_err(|err| format!("failed to open pool state {}: {err}", path.display()))?;
    let mut raw = String::new();
    let limit = MAX_STATE_FILE_BYTES.saturating_add(1);
    file.take(limit)
        .read_to_string(&mut raw)
        .map_err(|err| format!("failed to read pool state {}: {err}", path.display()))?;
    if u64::try_from(raw.len()).unwrap_or(u64::MAX) > MAX_STATE_FILE_BYTES {
        return Err(format!(
            "pool state {} exceeds maximum size of {MAX_STATE_FILE_BYTES} bytes",
            path.display()
        ));
    }
    serde_json::from_str(&raw)
        .map_err(|err| format!("failed to parse pool state {}: {err}", path.display()))
}

fn save_local_state(path: &Path, state: &LocalPoolState) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|err| {
            format!(
                "failed to create pool state directory {}: {err}",
                parent.display()
            )
        })?;
    }
    let encoded = serde_json::to_string_pretty(state)
        .map_err(|err| format!("failed to serialize pool state: {err}"))?;
    std::fs::write(path, encoded)
        .map_err(|err| format!("failed to write pool state {}: {err}", path.display()))
}

fn derive_link_token_hex(
    member_id: &str,
    issuer_device_key: &str,
    nonce: &[u8; 32],
    issued_at_secs: u64,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(LINK_CODE_DOMAIN);
    hasher.update(&(member_id.len() as u64).to_le_bytes());
    hasher.update(member_id.as_bytes());
    hasher.update(&(issuer_device_key.len() as u64).to_le_bytes());
    hasher.update(issuer_device_key.as_bytes());
    hasher.update(&issued_at_secs.to_le_bytes());
    hasher.update(nonce);
    hasher.finalize().to_hex().to_string()
}

fn render_response(result: Result<PoolSocketResponse, String>, is_json: bool) -> PoolOutcome {
    let response = match result {
        Ok(resp) => resp,
        Err(message) => {
            return PoolOutcome {
                exit_code: EXIT_FAILURE,
                stdout: None,
                stderr: Some(message),
            };
        }
    };

    if let PoolSocketResponse::Error { code, message } = response {
        if is_json {
            let body = serde_json::json!({
                "status": "error",
                "code": code,
                "message": message,
            });
            return PoolOutcome {
                exit_code: EXIT_FAILURE,
                stdout: None,
                stderr: Some(body.to_string()),
            };
        }
        return PoolOutcome {
            exit_code: EXIT_FAILURE,
            stdout: None,
            stderr: Some(format!("kiln pool error ({code}): {message}")),
        };
    }

    if is_json {
        return match serde_json::to_string_pretty(&response) {
            Ok(rendered) => PoolOutcome {
                exit_code: EXIT_OK,
                stdout: Some(rendered),
                stderr: None,
            },
            Err(err) => PoolOutcome {
                exit_code: EXIT_FAILURE,
                stdout: None,
                stderr: Some(format!("failed to format pool JSON output: {err}")),
            },
        };
    }

    let rendered = match response {
        PoolSocketResponse::PoolStatus(report) => format_status_text(&report),
        PoolSocketResponse::LinkCreated(report) => format_link_created_text(&report),
        PoolSocketResponse::LinkRedeemed(report) => format_link_redeemed_text(&report),
        PoolSocketResponse::LinkRevoked(report) => format_link_revoked_text(&report),
        PoolSocketResponse::QuarantineList(report) => format_quarantine_list_text(&report),
        PoolSocketResponse::BuildDispatched(report) => format!(
            "build dispatched: output={} digest={} builders={} nar_bytes={}",
            report.output_path,
            report.blake3_digest,
            report.verified_builders.join(","),
            report.nar_bytes_len,
        ),
        PoolSocketResponse::ShuttingDown { .. } => "pool daemon shutting down".to_owned(),
        PoolSocketResponse::Error { .. } => String::new(),
    };
    PoolOutcome {
        exit_code: EXIT_OK,
        stdout: Some(rendered),
        stderr: None,
    }
}

fn format_status_text(report: &PoolStatusReport) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "pool node: {} (owner: {})",
        report.builder_id, report.owner_id
    ));
    if !report.endpoint_id.is_empty() {
        lines.push(format!("iroh endpoint: {}", report.endpoint_id));
    }
    if !report.listen_addrs.is_empty() {
        lines.push(format!("listen addrs: {}", report.listen_addrs.join(", ")));
    }
    if !report.executor.is_empty() {
        lines.push(format!("executor: {}", report.executor));
    }
    let quota = report
        .lending_cap
        .systemd_cpu_quota_percent
        .map_or_else(|| "n/a".to_owned(), |pct| format!("{pct}%"));
    lines.push(format!(
        "lending cap: cpus={} memory_mib={} max_jobs={} cpu_quota={}",
        report.lending_cap.cpus, report.lending_cap.memory_mib, report.lending_cap.max_jobs, quota
    ));
    lines.push(format!("active peers: {}", report.active_peers.len()));
    for peer in &report.active_peers {
        let status = if peer.quarantined {
            "quarantined"
        } else if peer.reachable {
            "reachable"
        } else {
            "healthy"
        };
        lines.push(format!(
            "  - {} (owner: {}, endpoint: {}, status: {})",
            peer.builder_id, peer.owner_id, peer.endpoint_id, status
        ));
    }
    if report.active_link_codes > 0 {
        lines.push(format!("active link codes: {}", report.active_link_codes));
    }
    if report.quarantined_builders.is_empty() {
        lines.push("quarantined builders: none".to_owned());
    } else {
        lines.push(format!(
            "quarantined builders ({}): {}",
            report.quarantined_builders.len(),
            report.quarantined_builders.join(", ")
        ));
    }
    if report.credit_ledger.is_empty() {
        lines.push("credit ledger: empty".to_owned());
    } else {
        lines.push("credit ledger (milli-credits):".to_owned());
        for (member, balance) in &report.credit_ledger {
            lines.push(format!("  - {member}: {balance}"));
        }
    }
    lines.join("\n")
}

fn format_link_created_text(report: &LinkCodeReport) -> String {
    format!(
        "link code created:\n  token: {}\n  member: {}\n  issuer_device: {}\n  issued_at_secs: {}\n  expires_at_secs: {}",
        report.token,
        report.member_id,
        report.issuer_device_key,
        report.issued_at_secs,
        report.expires_at_secs
    )
}

fn format_link_redeemed_text(report: &LinkRedeemReport) -> String {
    format!(
        "link code redeemed: member={} device={} authorized={}",
        report.member_id, report.device_key, report.authorized
    )
}

fn format_link_revoked_text(report: &LinkRevokeReport) -> String {
    match &report.device_key {
        Some(device) => format!(
            "revoked device: member={} device={} scope={}",
            report.member_id, device, report.scope
        ),
        None => format!(
            "revoked member: member={} scope={}",
            report.member_id, report.scope
        ),
    }
}

fn format_quarantine_list_text(report: &QuarantineListReport) -> String {
    if report.quarantined_builders.is_empty() {
        "quarantined builders (0): none".to_owned()
    } else {
        let mut lines = Vec::with_capacity(report.quarantined_builders.len() + 1);
        lines.push(format!(
            "quarantined builders ({}):",
            report.quarantined_builders.len()
        ));
        for builder in &report.quarantined_builders {
            lines.push(format!("  - {builder}"));
        }
        lines.join("\n")
    }
}

#[allow(
    unknown_lints,
    ambient_clock,
    reason = "operator CLI captures system wall-clock time at entry; tests inject deterministic timestamps via execute_with_runtime"
)]
fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[allow(
    unknown_lints,
    ambient_random,
    reason = "operator CLI reads system entropy for single-use link tokens; tests inject deterministic nonces via execute_with_runtime"
)]
fn read_system_nonce() -> Result<[u8; 32], String> {
    let mut nonce = [0u8; 32];
    let mut file = std::fs::File::open("/dev/urandom")
        .map_err(|err| format!("failed to open /dev/urandom: {err}"))?;
    file.read_exact(&mut nonce)
        .map_err(|err| format!("failed to read entropy from /dev/urandom: {err}"))?;
    Ok(nonce)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::thread;

    fn args<'a>(slice: &'a [&'a str]) -> impl Iterator<Item = String> + 'a {
        slice.iter().map(|s| (*s).to_owned())
    }

    fn fixed_nonce() -> Result<[u8; 32], String> {
        Ok([0xABu8; 32])
    }

    #[test]
    fn pool_cli_parses_status_link_and_quarantine_arguments() -> Result<(), ParseError> {
        assert_eq!(
            parse_args(args(&["status", "--socket", "/tmp/pool.sock", "--json"]))?,
            PoolAction::Status {
                target: PoolTarget::Socket(PathBuf::from("/tmp/pool.sock")),
                is_json: true,
            }
        );
        assert_eq!(
            parse_args(args(&[
                "link",
                "create",
                "--member=britton",
                "--device=ed25519:desktop",
                "--socket=/tmp/p.sock",
            ]))?,
            PoolAction::LinkCreate {
                member_id: "britton".to_owned(),
                device_key: "ed25519:desktop".to_owned(),
                target: PoolTarget::Socket(PathBuf::from("/tmp/p.sock")),
                is_json: false,
            }
        );
        assert_eq!(
            parse_args(args(&[
                "link",
                "redeem",
                "--code",
                "kiln-pool-link-v1:abc",
                "--device",
                "ed25519:aspen3",
                "--json",
            ]))?,
            PoolAction::LinkRedeem {
                code: "kiln-pool-link-v1:abc".to_owned(),
                device_key: "ed25519:aspen3".to_owned(),
                target: PoolTarget::Socket(PathBuf::from(DEFAULT_POOL_SOCKET)),
                is_json: true,
            }
        );
        assert_eq!(
            parse_args(args(&[
                "link",
                "revoke",
                "--member",
                "britton",
                "--device",
                "ed25519:lost-laptop",
            ]))?,
            PoolAction::LinkRevoke {
                member_id: "britton".to_owned(),
                device_key: Some("ed25519:lost-laptop".to_owned()),
                target: PoolTarget::Socket(PathBuf::from(DEFAULT_POOL_SOCKET)),
                is_json: false,
            }
        );
        assert_eq!(
            parse_args(args(&["quarantine", "list", "--json"]))?,
            PoolAction::QuarantineList {
                target: PoolTarget::Socket(PathBuf::from(DEFAULT_POOL_SOCKET)),
                is_json: true,
            }
        );
        assert!(parse_args(args(&["status", "--socket", "/a", "--state", "/b"])).is_err());
        assert!(parse_args(args(&["quarantine", "clear"])).is_err());
        assert!(parse_args(args(&["link", "create", "--member", "britton"])).is_err());
        Ok(())
    }

    #[test]
    fn pool_cli_status_and_quarantine_format_json_and_text_over_mock_unix_socket()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("kiln-pool-cli-sock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let sock_path = dir.join("pool.sock");
        let listener = UnixListener::bind(&sock_path)?;

        let server = thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut raw = String::new();
                let _ = stream.read_to_string(&mut raw);
                let req: Result<PoolSocketRequest, _> = serde_json::from_str(raw.trim());
                let resp = match req {
                    Ok(PoolSocketRequest::PoolStatus) => {
                        let mut ledger = BTreeMap::new();
                        ledger.insert("alice".to_owned(), 12_000);
                        ledger.insert("bob".to_owned(), -4_000);
                        PoolSocketResponse::PoolStatus(PoolStatusReport {
                            builder_id: "aspen3".to_owned(),
                            owner_id: "britton".to_owned(),
                            endpoint_id: String::new(),
                            listen_addrs: Vec::new(),
                            executor: String::new(),
                            active_peers: vec![PoolPeerReport {
                                builder_id: "leviathan".to_owned(),
                                owner_id: "alice".to_owned(),
                                endpoint_id: "ep-leviathan".to_owned(),
                                quarantined: false,
                                reachable: false,
                            }],
                            quarantined_builders: vec!["rogue-peer".to_owned()],
                            lending_cap: LendingCapReport {
                                cpus: 8,
                                memory_mib: 16_384,
                                max_jobs: 4,
                                systemd_cpu_quota_percent: Some(800),
                            },
                            credit_ledger: ledger,
                            active_link_codes: 0,
                        })
                    }
                    Ok(PoolSocketRequest::QuarantineList) => {
                        PoolSocketResponse::QuarantineList(QuarantineListReport {
                            quarantined_builders: vec!["rogue-peer".to_owned()],
                        })
                    }
                    _ => PoolSocketResponse::Error {
                        code: "unexpected".to_owned(),
                        message: "unexpected request".to_owned(),
                    },
                };
                if let Ok(encoded) = serde_json::to_string(&resp) {
                    let _ = stream.write_all(encoded.as_bytes());
                    let _ = stream.write_all(b"\n");
                }
            }
        });

        let sock_str = sock_path.to_string_lossy().into_owned();

        // 1. status --json
        let status_json = execute_with_runtime(
            args(&["status", "--socket", &sock_str, "--json"]),
            1_000,
            fixed_nonce,
        );
        assert_eq!(status_json.exit_code, EXIT_OK);
        let parsed: PoolSocketResponse =
            serde_json::from_str(status_json.stdout.as_deref().unwrap_or_default())?;
        assert!(matches!(
            parsed,
            PoolSocketResponse::PoolStatus(ref r)
                if r.builder_id == "aspen3"
                    && r.quarantined_builders == vec!["rogue-peer".to_owned()]
                    && r.lending_cap.systemd_cpu_quota_percent == Some(800)
        ));

        // 2. status (text)
        let status_text =
            execute_with_runtime(args(&["status", "--socket", &sock_str]), 1_000, fixed_nonce);
        assert_eq!(status_text.exit_code, EXIT_OK);
        let text = status_text.stdout.as_deref().unwrap_or_default();
        assert!(text.contains("pool node: aspen3 (owner: britton)"));
        assert!(text.contains("cpu_quota=800%"));
        assert!(text.contains("quarantined builders (1): rogue-peer"));

        // 3. quarantine list --json
        let q_json = execute_with_runtime(
            args(&["quarantine", "list", "--socket", &sock_str, "--json"]),
            1_000,
            fixed_nonce,
        );
        assert_eq!(q_json.exit_code, EXIT_OK);
        let q_parsed: PoolSocketResponse =
            serde_json::from_str(q_json.stdout.as_deref().unwrap_or_default())?;
        assert_eq!(
            q_parsed,
            PoolSocketResponse::QuarantineList(QuarantineListReport {
                quarantined_builders: vec!["rogue-peer".to_owned()],
            })
        );

        // 4. quarantine list (text)
        let q_text = execute_with_runtime(
            args(&["quarantine", "list", "--socket", &sock_str]),
            1_000,
            fixed_nonce,
        );
        assert_eq!(q_text.exit_code, EXIT_OK);
        let q_out = q_text.stdout.as_deref().unwrap_or_default();
        assert!(q_out.contains("quarantined builders (1):"));
        assert!(q_out.contains("- rogue-peer"));

        let _ = server.join();
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn pool_cli_link_lifecycle_create_redeem_replay_and_revoke_against_local_state()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("kiln-pool-cli-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let state_path = dir.join("pool-state.json");
        let state_str = state_path.to_string_lossy().into_owned();

        // 1. Create a 10m single-use link code.
        let created = execute_with_runtime(
            args(&[
                "link",
                "create",
                "--member",
                "britton",
                "--device",
                "ed25519:britton-desktop",
                "--state",
                &state_str,
                "--json",
            ]),
            5_000,
            fixed_nonce,
        );
        assert_eq!(created.exit_code, EXIT_OK);
        let created_resp: PoolSocketResponse =
            serde_json::from_str(created.stdout.as_deref().unwrap_or_default())?;
        let token = match created_resp {
            PoolSocketResponse::LinkCreated(report) => {
                assert!(report.token.starts_with(LINK_CODE_PREFIX));
                assert_eq!(report.expires_at_secs, 5_600);
                report.token
            }
            other => return Err(format!("unexpected response: {other:?}").into()),
        };

        // 2. Redeem once within TTL succeeds.
        let redeemed = execute_with_runtime(
            args(&[
                "link",
                "redeem",
                "--code",
                &token,
                "--device",
                "ed25519:aspen3",
                "--state",
                &state_str,
            ]),
            5_599,
            fixed_nonce,
        );
        assert_eq!(redeemed.exit_code, EXIT_OK);
        assert!(
            redeemed
                .stdout
                .as_deref()
                .unwrap_or_default()
                .contains("member=britton device=ed25519:aspen3 authorized=true")
        );

        // 3. Replay fails closed.
        let replay = execute_with_runtime(
            args(&[
                "link",
                "redeem",
                "--code",
                &token,
                "--device",
                "ed25519:attacker",
                "--state",
                &state_str,
                "--json",
            ]),
            5_599,
            fixed_nonce,
        );
        assert_eq!(replay.exit_code, EXIT_FAILURE);
        assert!(
            replay
                .stderr
                .as_deref()
                .unwrap_or_default()
                .contains("already_redeemed")
        );

        // 4. Revoke device succeeds and blocks that device from issuing future codes.
        let revoked = execute_with_runtime(
            args(&[
                "link",
                "revoke",
                "--member",
                "britton",
                "--device",
                "ed25519:aspen3",
                "--state",
                &state_str,
            ]),
            5_700,
            fixed_nonce,
        );
        assert_eq!(revoked.exit_code, EXIT_OK);
        assert!(
            revoked
                .stdout
                .as_deref()
                .unwrap_or_default()
                .contains("revoked device: member=britton device=ed25519:aspen3 scope=device")
        );

        let blocked_create = execute_with_runtime(
            args(&[
                "link",
                "create",
                "--member",
                "britton",
                "--device",
                "ed25519:aspen3",
                "--state",
                &state_str,
            ]),
            5_701,
            fixed_nonce,
        );
        assert_eq!(blocked_create.exit_code, EXIT_FAILURE);
        assert!(
            blocked_create
                .stderr
                .as_deref()
                .unwrap_or_default()
                .contains("member_revoked")
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn pool_cli_parses_daemon_flags_and_enforces_fail_closed_validation() -> Result<(), ParseError>
    {
        let ep_hex = "28cf19f99706446aecf018707285beb6c9fa5795638333506ec4193476a72398";
        let peer_arg = format!("{ep_hex}@192.168.1.252:7781");
        let parsed = parse_args_with_state_dir(
            args(&[
                "--socket=/run/p2p-builder-pool/socket",
                "daemon",
                "--group=wheel",
                "--admission-mode=quorum",
                "--quorum-min-builders=2",
                "--relay=https://relay.onix.computer",
                "--listen-port=7781",
                "--peers-file=/etc/kiln/mantle-cas-peers.json",
                "--peer",
                &peer_arg,
                "--lend",
                "--cpus=8",
                "--memory=16G",
                "--jobs=4",
            ]),
            Some(PathBuf::from("/var/lib/p2p-builder-pool")),
        )?;
        let PoolAction::Daemon(cfg) = parsed else {
            return Err(ParseError::Usage("expected Daemon action".to_owned()));
        };
        assert_eq!(
            cfg.socket_path,
            PathBuf::from("/run/p2p-builder-pool/socket")
        );
        assert_eq!(cfg.group, "wheel");
        assert_eq!(cfg.admission_mode, P2pPoolAdmissionMode::Quorum);
        assert_eq!(cfg.quorum_min_builders, 2);
        assert_eq!(
            cfg.relay_url.as_deref(),
            Some("https://relay.onix.computer")
        );
        assert_eq!(cfg.listen_port, 7781);
        assert_eq!(
            cfg.state_dir,
            Some(PathBuf::from("/var/lib/p2p-builder-pool"))
        );
        assert_eq!(
            cfg.peers_file,
            Some(PathBuf::from("/etc/kiln/mantle-cas-peers.json"))
        );
        assert_eq!(cfg.peers.len(), 1);
        assert_eq!(
            cfg.lend,
            Some(P2pPoolLendConfig {
                cpus: 8,
                memory: "16G".to_owned(),
                jobs: 4,
            })
        );

        // Fail-closed validation: quorum < 2 rejected.
        assert!(
            parse_args(args(&[
                "daemon",
                "--admission-mode=quorum",
                "--quorum-min-builders=1",
            ]))
            .is_err()
        );

        // Fail-closed validation: trusted-fleet without key rejected.
        assert!(parse_args(args(&["daemon", "--admission-mode=trusted-fleet"])).is_err());

        // Fail-closed validation: trusted-fleet with key accepted.
        assert!(
            parse_args(args(&[
                "daemon",
                "--admission-mode=trusted-fleet",
                "--trusted-builder-key",
                ep_hex,
            ]))
            .is_ok()
        );

        // Fail-closed validation: jobs > cpus rejected when --lend is enabled.
        assert!(
            parse_args(args(&[
                "daemon",
                "--lend",
                "--cpus=2",
                "--memory=4G",
                "--jobs=4",
            ]))
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn pool_cli_status_and_link_lifecycle_against_live_iroh_daemon()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir =
            std::env::temp_dir().join(format!("kiln-pool-live-daemon-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let sock_path = dir.join("pool.sock");
        let state_dir = dir.join("state");

        let daemon_sock = sock_path.clone();
        let daemon_state_dir = state_dir.clone();
        let daemon_thread = thread::spawn(move || {
            let sock_str = daemon_sock.to_string_lossy().into_owned();
            let state_str = daemon_state_dir.to_string_lossy().into_owned();
            execute_with_runtime_and_state_dir(
                args(&[
                    "daemon",
                    "--socket",
                    &sock_str,
                    "--bind-addr=127.0.0.1",
                    "--listen-port=0",
                    "--state-dir",
                    &state_str,
                    "--builder-id=cli-test-node",
                    "--owner-id=britton",
                    "--lend",
                    "--cpus=4",
                    "--memory=8G",
                    "--jobs=2",
                ]),
                10_000,
                fixed_nonce,
                None,
            )
        });

        // Wait for daemon Unix socket to become ready (up to 5s).
        let mut ready = false;
        for _ in 0..100 {
            if sock_path.exists() && UnixStream::connect(&sock_path).is_ok() {
                ready = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(ready, "live kiln pool daemon socket did not become ready");

        let sock_str = sock_path.to_string_lossy().into_owned();
        let status = execute_with_runtime(
            args(&["status", "--socket", &sock_str, "--json"]),
            10_000,
            fixed_nonce,
        );
        assert_eq!(status.exit_code, EXIT_OK, "stderr: {:?}", status.stderr);
        let parsed: PoolSocketResponse =
            serde_json::from_str(status.stdout.as_deref().unwrap_or_default())?;
        let endpoint_id = match parsed {
            PoolSocketResponse::PoolStatus(report) => {
                assert_eq!(report.builder_id, "cli-test-node");
                assert_eq!(report.owner_id, "britton");
                assert_eq!(report.endpoint_id.len(), 64);
                assert!(!report.listen_addrs.is_empty());
                assert_eq!(report.lending_cap.cpus, 4);
                assert_eq!(report.lending_cap.max_jobs, 2);
                report.endpoint_id
            }
            other => return Err(format!("unexpected status response: {other:?}").into()),
        };

        // Verify persisted 32-byte Iroh secret key file exists inside --state-dir.
        let key_bytes = std::fs::read(state_dir.join("iroh-secret.key"))?;
        assert_eq!(key_bytes.len(), 32);
        assert!(!endpoint_id.is_empty());

        // Create and redeem a link code against the live daemon.
        let created = execute_with_runtime(
            args(&[
                "link",
                "create",
                "--member=britton",
                "--device=ed25519:desktop",
                "--socket",
                &sock_str,
                "--json",
            ]),
            10_000,
            fixed_nonce,
        );
        assert_eq!(created.exit_code, EXIT_OK, "stderr: {:?}", created.stderr);
        let created_resp: PoolSocketResponse =
            serde_json::from_str(created.stdout.as_deref().unwrap_or_default())?;
        let token = match created_resp {
            PoolSocketResponse::LinkCreated(r) => r.token,
            other => return Err(format!("unexpected link create response: {other:?}").into()),
        };

        let redeemed = execute_with_runtime(
            args(&[
                "link",
                "redeem",
                "--code",
                &token,
                "--device=ed25519:aspen3",
                "--socket",
                &sock_str,
                "--json",
            ]),
            10_000,
            fixed_nonce,
        );
        assert_eq!(redeemed.exit_code, EXIT_OK, "stderr: {:?}", redeemed.stderr);

        // Shut down live daemon cleanly via Unix socket RPC.
        let shutdown_resp = exchange_socket(&sock_path, &PoolSocketRequest::Shutdown)?;
        assert!(matches!(
            shutdown_resp,
            PoolSocketResponse::ShuttingDown {
                shutting_down: true
            }
        ));
        let daemon_outcome = daemon_thread.join().map_err(|_| "daemon thread panicked")?;
        assert_eq!(
            daemon_outcome.exit_code, EXIT_OK,
            "daemon stderr: {:?}",
            daemon_outcome.stderr
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn pool_cli_parses_probe_dispatch_and_new_daemon_flags() -> Result<(), ParseError> {
        // New daemon flags: --iroh-secret-key, --peer-port, --executor, --mantle-bin, --nix-store-bin
        let parsed = parse_args(args(&[
            "daemon",
            "--listen-port=7782",
            "--peer-port=7782",
            "--iroh-secret-key=/var/lib/kiln-mantle/cas/iroh-secret.key",
            "--executor=mantle",
            "--mantle-bin=/run/current-system/sw/bin/mantle",
            "--nix-store-bin=/nonexistent/nix-store",
        ]))?;
        let PoolAction::Daemon(cfg) = parsed else {
            return Err(ParseError::Usage("expected Daemon action".to_owned()));
        };
        assert_eq!(cfg.listen_port, 7782);
        assert_eq!(cfg.peer_port, Some(7782));
        assert_eq!(
            cfg.iroh_secret_key,
            Some(PathBuf::from("/var/lib/kiln-mantle/cas/iroh-secret.key"))
        );
        assert_eq!(cfg.executor_kind, P2pPoolExecutorKind::Mantle);
        assert_eq!(
            cfg.mantle_bin,
            PathBuf::from("/run/current-system/sw/bin/mantle")
        );
        assert_eq!(cfg.nix_store_bin, PathBuf::from("/nonexistent/nix-store"));

        // Fail-closed validation: --peer-port=0 and invalid --executor rejected.
        assert!(parse_args(args(&["daemon", "--peer-port=0"])).is_err());
        assert!(parse_args(args(&["daemon", "--executor=bogus"])).is_err());

        // `kiln pool probe`
        assert_eq!(
            parse_args(args(&["probe", "--socket", "/tmp/pool.sock", "--json"]))?,
            PoolAction::Probe {
                socket: PathBuf::from("/tmp/pool.sock"),
                is_json: true,
            }
        );
        assert_eq!(
            parse_args(args(&["--socket=/tmp/lead.sock", "probe"]))?,
            PoolAction::Probe {
                socket: PathBuf::from("/tmp/lead.sock"),
                is_json: false,
            }
        );

        // `kiln pool dispatch`
        assert_eq!(
            parse_args(args(&[
                "dispatch",
                "--drv-path",
                "/tmp/demo.ncl",
                "--drv-hash",
                "abcdef",
                "--input-file",
                "/tmp/in.ncl",
                "--output-file",
                "/tmp/out.nar",
                "--socket",
                "/tmp/pool.sock",
                "--json",
            ]))?,
            PoolAction::Dispatch {
                drv_path: "/tmp/demo.ncl".to_owned(),
                drv_hash: Some("abcdef".to_owned()),
                input_file: Some(PathBuf::from("/tmp/in.ncl")),
                output_file: Some(PathBuf::from("/tmp/out.nar")),
                socket: PathBuf::from("/tmp/pool.sock"),
                is_json: true,
            }
        );
        assert!(parse_args(args(&["dispatch", "--json"])).is_err());
        Ok(())
    }

    #[test]
    fn pool_cli_probe_and_dispatch_round_trip_against_live_iroh_mantle_daemons()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "kiln-pool-cli-probe-dispatch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;

        let write_hex_key = |name: &str, seed: u8| -> Result<PathBuf, Box<dyn std::error::Error>> {
            let hex: String = [seed; 32].iter().map(|b| format!("{b:02x}")).collect();
            let p = dir.join(name);
            std::fs::write(&p, format!("{hex}\n"))?;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o400))?;
            Ok(p)
        };
        let coord_key = write_hex_key("coord.key", 0x61)?;
        let w1_key = write_hex_key("w1.key", 0x62)?;
        let w2_key = write_hex_key("w2.key", 0x63)?;

        // Deterministic fake mantle script so test works identically with or without host `mantle`.
        let fake_mantle = dir.join("fake-mantle.sh");
        let script = "#!/bin/sh\nset -eu\nstate_dir=\"$2\"\nstore_dir=\"$4\"\nncl_file=\"$7\"\n[ -d \"$state_dir\" ]\n[ -d \"$store_dir\" ]\nout_path=\"$store_dir/177gxi892srzvsxabwhi5c1cgvjh4l6r-cli-dispatch\"\ncat \"$ncl_file\" > \"$out_path\"\nprintf '{\"schema\":\"crunch-build-report-v1\",\"outcomes\":[{\"outputs\":[{\"name\":\"out\",\"path\":\"%s\",\"artifact_attestation\":{\"logical_path\":\"/mantle/store/177gxi892srzvsxabwhi5c1cgvjh4l6r-cli-dispatch\"}}]}]}\\n' \"$out_path\"\n";
        std::fs::write(&fake_mantle, script)?;
        std::fs::set_permissions(&fake_mantle, std::fs::Permissions::from_mode(0o755))?;
        let mantle_str = fake_mantle.to_string_lossy().into_owned();

        let wait_sock = |sock: &Path| -> bool {
            for _ in 0..100 {
                if sock.exists() && UnixStream::connect(sock).is_ok() {
                    return true;
                }
                thread::sleep(Duration::from_millis(50));
            }
            false
        };

        let w1_sock = dir.join("w1.sock");
        let w2_sock = dir.join("w2.sock");
        let coord_sock = dir.join("coord.sock");

        let spawn_worker = |sock: PathBuf,
                            key: PathBuf,
                            builder: &'static str,
                            owner: &'static str,
                            mantle_bin: String| {
            thread::spawn(move || {
                let s = sock.to_string_lossy().into_owned();
                let k = key.to_string_lossy().into_owned();
                execute_with_runtime_and_state_dir(
                    args(&[
                        "daemon",
                        "--socket",
                        &s,
                        "--bind-addr=127.0.0.1",
                        "--listen-port=0",
                        "--iroh-secret-key",
                        &k,
                        "--builder-id",
                        builder,
                        "--owner-id",
                        owner,
                        "--executor=mantle",
                        "--mantle-bin",
                        &mantle_bin,
                        "--nix-store-bin=/nonexistent/nix-store",
                    ]),
                    20_000,
                    fixed_nonce,
                    None,
                )
            })
        };

        let w1_thread = spawn_worker(
            w1_sock.clone(),
            w1_key,
            "aspen1",
            "alice",
            mantle_str.clone(),
        );
        let w2_thread = spawn_worker(w2_sock.clone(), w2_key, "aspen2", "bob", mantle_str.clone());
        assert!(wait_sock(&w1_sock), "w1 socket not ready");
        assert!(wait_sock(&w2_sock), "w2 socket not ready");

        let get_ep_and_addr =
            |sock: &Path| -> Result<(String, String), Box<dyn std::error::Error>> {
                let resp = exchange_socket(sock, &PoolSocketRequest::PoolStatus)?;
                match resp {
                    PoolSocketResponse::PoolStatus(r) => {
                        let addr = r
                            .listen_addrs
                            .first()
                            .cloned()
                            .ok_or("worker missing listen_addrs")?;
                        assert_eq!(r.executor, "mantle");
                        Ok((r.endpoint_id, addr))
                    }
                    other => Err(format!("unexpected status: {other:?}").into()),
                }
            };
        let (w1_ep, w1_addr) = get_ep_and_addr(&w1_sock)?;
        let (w2_ep, w2_addr) = get_ep_and_addr(&w2_sock)?;

        let peer1_arg = format!("{w1_ep}@{w1_addr}");
        let peer2_arg = format!("{w2_ep}@{w2_addr}");
        let coord_sock_clone = coord_sock.clone();
        let coord_thread = thread::spawn(move || {
            let s = coord_sock_clone.to_string_lossy().into_owned();
            let k = coord_key.to_string_lossy().into_owned();
            execute_with_runtime_and_state_dir(
                args(&[
                    "daemon",
                    "--socket",
                    &s,
                    "--bind-addr=127.0.0.1",
                    "--listen-port=0",
                    "--iroh-secret-key",
                    &k,
                    "--builder-id=aspen3",
                    "--owner-id=carol",
                    "--executor=auto",
                    "--mantle-bin",
                    &mantle_str,
                    "--nix-store-bin=/nonexistent/nix-store",
                    "--peer",
                    &peer1_arg,
                    "--peer",
                    &peer2_arg,
                ]),
                20_000,
                fixed_nonce,
                None,
            )
        });
        assert!(wait_sock(&coord_sock), "coord socket not ready");

        let coord_sock_str = coord_sock.to_string_lossy().into_owned();

        // 1. `kiln pool probe --json`
        let probed = execute_with_runtime(
            args(&["probe", "--socket", &coord_sock_str, "--json"]),
            20_000,
            fixed_nonce,
        );
        assert_eq!(probed.exit_code, EXIT_OK, "stderr: {:?}", probed.stderr);
        let probed_resp: PoolSocketResponse =
            serde_json::from_str(probed.stdout.as_deref().unwrap_or_default())?;
        match probed_resp {
            PoolSocketResponse::PoolStatus(report) => {
                assert_eq!(report.executor, "auto");
                assert_eq!(report.active_peers.len(), 2);
                assert!(report.active_peers.iter().all(|p| p.reachable));
            }
            other => return Err(format!("unexpected probe response: {other:?}").into()),
        }

        // 2. `kiln pool dispatch --drv-path <local.ncl> --output-file <out.nar> --json`
        let local_ncl = dir.join("demo.ncl");
        let ncl_contents = b"{ name = \"cli-dispatch-demo\" }\n";
        std::fs::write(&local_ncl, ncl_contents)?;
        let out_nar = dir.join("verified/output.nar");
        let local_ncl_str = local_ncl.to_string_lossy().into_owned();
        let out_nar_str = out_nar.to_string_lossy().into_owned();

        let dispatched_json = execute_with_runtime(
            args(&[
                "dispatch",
                "--drv-path",
                &local_ncl_str,
                "--output-file",
                &out_nar_str,
                "--socket",
                &coord_sock_str,
                "--json",
            ]),
            20_000,
            fixed_nonce,
        );
        assert_eq!(
            dispatched_json.exit_code, EXIT_OK,
            "stderr: {:?}",
            dispatched_json.stderr
        );
        let dispatch_resp: PoolSocketResponse =
            serde_json::from_str(dispatched_json.stdout.as_deref().unwrap_or_default())?;
        match dispatch_resp {
            PoolSocketResponse::BuildDispatched(report) => {
                assert_eq!(
                    report.drv_hash,
                    blake3::hash(ncl_contents).to_hex().to_string()
                );
                assert_eq!(
                    report.output_path,
                    "/mantle/store/177gxi892srzvsxabwhi5c1cgvjh4l6r-cli-dispatch"
                );
                assert_eq!(report.verified_builders.len(), 2);
                assert!(report.nar_bytes.is_none());
                let written = std::fs::read(&out_nar)?;
                assert_eq!(written.len(), report.nar_bytes_len);
                assert_eq!(
                    blake3::hash(&written).to_hex().to_string(),
                    report.blake3_digest
                );
            }
            other => return Err(format!("unexpected dispatch response: {other:?}").into()),
        }

        // 3. `kiln pool dispatch --drv-path mantle:inline --input-file <local.ncl>` (text output)
        let dispatched_text = execute_with_runtime(
            args(&[
                "dispatch",
                "--drv-path=mantle:inline",
                "--input-file",
                &local_ncl_str,
                "--socket",
                &coord_sock_str,
            ]),
            20_000,
            fixed_nonce,
        );
        assert_eq!(
            dispatched_text.exit_code, EXIT_OK,
            "stderr: {:?}",
            dispatched_text.stderr
        );
        let text = dispatched_text.stdout.as_deref().unwrap_or_default();
        assert!(text.contains("build dispatched: output=/mantle/store/"));
        assert!(text.contains("nar_bytes="));

        // Clean shutdown of all 3 daemons.
        let _ = exchange_socket(&coord_sock, &PoolSocketRequest::Shutdown)?;
        let _ = exchange_socket(&w1_sock, &PoolSocketRequest::Shutdown)?;
        let _ = exchange_socket(&w2_sock, &PoolSocketRequest::Shutdown)?;
        assert_eq!(
            coord_thread.join().map_err(|_| "coord panicked")?.exit_code,
            EXIT_OK
        );
        assert_eq!(
            w1_thread.join().map_err(|_| "w1 panicked")?.exit_code,
            EXIT_OK
        );
        assert_eq!(
            w2_thread.join().map_err(|_| "w2 panicked")?.exit_code,
            EXIT_OK
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
