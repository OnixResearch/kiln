//! Operator CLI for the Wave 15 Zero-Trust P2P Nix/Mantle Builder Pool (`kiln pool`).
//!
//! Supports:
//! - `kiln pool status [--socket PATH | --state PATH] [--json]`
//! - `kiln pool link create|redeem|revoke ...`
//! - `kiln pool quarantine list [--socket PATH | --state PATH] [--json]`
//!
//! Talks to a running pool daemon over a Unix domain socket (default
//! `/run/p2p-builder-pool/socket`) or operates directly on a local JSON state file
//! when `--state PATH` is supplied.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub(crate) const DEFAULT_POOL_SOCKET: &str = "/run/p2p-builder-pool/socket";
pub(crate) const LINK_CODE_PREFIX: &str = "kiln-pool-link-v1:";
pub(crate) const DEVICE_LINK_CODE_TTL_SECS: u64 = 600;
const LINK_CODE_DOMAIN: &[u8] = b"kiln.p2p-builder-pool.device-link-code.v1";

const SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_SOCKET_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_STATE_FILE_BYTES: u64 = 4 * 1024 * 1024;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub(crate) const USAGE: &str = "\
usage: kiln pool <status|link|quarantine> [options]

subcommands:
  status [--socket PATH | --state PATH] [--json]
      query active peers, quarantined builders, lending caps, and credit ledger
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
    Status {
        target: PoolTarget,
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
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct PoolStatusReport {
    pub(crate) builder_id: String,
    pub(crate) owner_id: String,
    pub(crate) active_peers: Vec<PoolPeerReport>,
    pub(crate) quarantined_builders: Vec<String>,
    pub(crate) lending_cap: LendingCapReport,
    pub(crate) credit_ledger: BTreeMap<String, i64>,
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

pub(crate) fn execute(arguments: impl Iterator<Item = String>) -> PoolOutcome {
    let now_secs = current_unix_secs();
    execute_with_runtime(arguments, now_secs, read_system_nonce)
}

pub(crate) fn execute_with_runtime(
    arguments: impl Iterator<Item = String>,
    now_secs: u64,
    nonce_fn: fn() -> Result<[u8; 32], String>,
) -> PoolOutcome {
    let action = match parse_args(arguments) {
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
        PoolAction::Status { target, is_json } => {
            let result = match target {
                PoolTarget::Socket(path) => exchange_socket(&path, &PoolSocketRequest::PoolStatus),
                PoolTarget::StateFile(path) => handle_local_state(
                    &path,
                    &PoolSocketRequest::PoolStatus,
                    now_secs,
                    nonce_fn,
                ),
            };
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

pub(crate) fn parse_args(arguments: impl Iterator<Item = String>) -> Result<PoolAction, ParseError> {
    let mut args = arguments.peekable();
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
        "status" => parse_status_args(args),
        "link" => parse_link_args(args),
        "quarantine" => parse_quarantine_args(args),
        other => Err(ParseError::Usage(format!(
            "unsupported kiln pool subcommand: {other}\n\n{USAGE}"
        ))),
    }
}

fn parse_status_args(args: impl Iterator<Item = String>) -> Result<PoolAction, ParseError> {
    let mut socket: Option<PathBuf> = None;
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

fn parse_quarantine_args(
    mut args: impl Iterator<Item = String>,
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
    let mut socket: Option<PathBuf> = None;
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

fn parse_link_args(mut args: impl Iterator<Item = String>) -> Result<PoolAction, ParseError> {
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
    let mut socket: Option<PathBuf> = None;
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

fn exchange_socket(
    socket_path: &Path,
    request: &PoolSocketRequest,
) -> Result<PoolSocketResponse, String> {
    let mut stream = UnixStream::connect(socket_path).map_err(|err| {
        format!(
            "failed to connect to pool socket {}: {err}",
            socket_path.display()
        )
    })?;
    stream
        .set_read_timeout(Some(SOCKET_IO_TIMEOUT))
        .map_err(|err| format!("failed to set socket read timeout: {err}"))?;
    stream
        .set_write_timeout(Some(SOCKET_IO_TIMEOUT))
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
            active_peers: state.active_peers.clone(),
            quarantined_builders: state.quarantined_builders.iter().cloned().collect(),
            lending_cap: state.lending_cap,
            credit_ledger: state.credit_ledger.clone(),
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
    let quota = report
        .lending_cap
        .systemd_cpu_quota_percent
        .map_or_else(|| "n/a".to_owned(), |pct| format!("{pct}%"));
    lines.push(format!(
        "lending cap: cpus={} memory_mib={} max_jobs={} cpu_quota={}",
        report.lending_cap.cpus,
        report.lending_cap.memory_mib,
        report.lending_cap.max_jobs,
        quota
    ));
    lines.push(format!("active peers: {}", report.active_peers.len()));
    for peer in &report.active_peers {
        let status = if peer.quarantined {
            "quarantined"
        } else {
            "healthy"
        };
        lines.push(format!(
            "  - {} (owner: {}, endpoint: {}, status: {})",
            peer.builder_id, peer.owner_id, peer.endpoint_id, status
        ));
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
        let dir = std::env::temp_dir().join(format!(
            "kiln-pool-cli-sock-{}",
            std::process::id()
        ));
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
                            active_peers: vec![PoolPeerReport {
                                builder_id: "leviathan".to_owned(),
                                owner_id: "alice".to_owned(),
                                endpoint_id: "ep-leviathan".to_owned(),
                                quarantined: false,
                            }],
                            quarantined_builders: vec!["rogue-peer".to_owned()],
                            lending_cap: LendingCapReport {
                                cpus: 8,
                                memory_mib: 16_384,
                                max_jobs: 4,
                                systemd_cpu_quota_percent: Some(800),
                            },
                            credit_ledger: ledger,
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
        let status_text = execute_with_runtime(
            args(&["status", "--socket", &sock_str]),
            1_000,
            fixed_nonce,
        );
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
        let dir = std::env::temp_dir().join(format!(
            "kiln-pool-cli-state-{}",
            std::process::id()
        ));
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
}
