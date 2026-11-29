//! One-operation Cloud Hypervisor v54 precopy migration bridge per host.
//!
//! The target listens on an explicit direct address, writes its handoff and
//! connects to the destination VMM's `receive-migration` socket. The source
//! binds a fresh protected socket for the source VMM's `send-migration`,
//! reads the handoff and dials. Both write canonical Aspen evidence and an
//! outcome record into a create-only evidence directory.
//!
//! Exit codes: 0 delivered, 1 refused before any effect, 2 refused by the
//! transport before consumption, 3 consumed and uncertain (reconcile; never
//! retry), 77 prerequisites missing (no effect).
#![feature(register_tool)]
#![register_tool(tigerstyle)]
#![allow(
    tigerstyle::non_trait_imports,
    reason = "the binary is the visible composition root for the bridge, ledger and Aspen handoff"
)]
#![allow(
    tigerstyle::path_segment_repetition,
    reason = "argument and prerequisite names mirror their CLI flags"
)]

use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use kiln_microvm::bridge::MigrationBridgePlan;
use kiln_migration_bridge::qualification::OperatorReservation;
use kiln_migration_bridge::{BridgeOutcome, LocalProcess, MigrationService, Side, Verdict};
use tokio::sync::watch;

#[path = "main/arguments.rs"]
mod arguments;
#[path = "main/prerequisites.rs"]
mod prerequisites;
#[path = "main/record.rs"]
mod record;

use record::record;

const EXIT_FAILED: i32 = 1;
const EXIT_REFUSED: i32 = 2;
const EXIT_UNCERTAIN: i32 = 3;
const EXIT_SKIPPED: i32 = 77;
const MAX_DOCUMENT_BYTES: u64 = 65_536;
const OVERFLOW_PROBE_BYTES: u64 = 1;
const KEY_BYTES: usize = 32;
const GROUP_OTHER_BITS: u32 = 0o077;
const REQUIRED_VARIABLE: &str = "KILN_MICROVM_REQUIRED";

#[allow(
    tigerstyle::ambient_env,
    reason = "the binary shell captures argv and the required-mode switch once"
)]
fn main() {
    let is_required = std::env::var_os(REQUIRED_VARIABLE).is_some_and(|value| value == "1");
    let code = match run(std::env::args().skip(1), is_required) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            EXIT_FAILED
        }
    };
    std::process::exit(code);
}

fn run(arguments: impl Iterator<Item = String>, is_required: bool) -> Result<i32, String> {
    let mut arguments = arguments.peekable();
    if arguments.peek().map(String::as_str) == Some("public-key") {
        return public_key(arguments.nth(1), arguments.next());
    }
    let arguments = arguments::parse(arguments)?;
    let vmm = match prerequisites::check(&arguments.vmm_binary, arguments.vmm_pid) {
        Ok(vmm) => vmm,
        Err(reason) if is_required => return Err(format!("{REQUIRED_VARIABLE}=1: {reason}")),
        Err(reason) => {
            println!("SKIP: {reason}");
            return Ok(EXIT_SKIPPED);
        }
    };
    let (mut service, secret) = prepare(&arguments, &vmm)?;
    std::fs::create_dir(&arguments.evidence).map_err(|error| {
        format!(
            "create-only evidence directory {}: {error}",
            arguments.evidence.display()
        )
    })?;
    let outcome = execute(&mut service, &arguments, &secret)?;
    record(&arguments.evidence, &outcome, &vmm)?;
    println!(
        "{} {} verdict={}",
        outcome.side.as_str(),
        outcome.plan_identity,
        outcome.verdict.as_str()
    );
    Ok(match outcome.verdict {
        Verdict::Delivered => 0,
        Verdict::Refused => EXIT_REFUSED,
        Verdict::ReconcileRequired => EXIT_UNCERTAIN,
    })
}

/// Admit the plan against the operator expectation and open the ledger.
fn prepare(
    arguments: &arguments::Arguments,
    vmm: &prerequisites::Vmm,
) -> Result<(MigrationService<OperatorReservation>, [u8; KEY_BYTES]), String> {
    let plan: MigrationBridgePlan = document(&arguments.plan)?;
    let expected: MigrationBridgePlan = document(&arguments.expectation)?;
    let secret = key(&arguments.key)?;
    let process = LocalProcess {
        uid: vmm.uid,
        pid: vmm.pid,
    };
    let reservation = OperatorReservation::open(
        &expected,
        arguments.side,
        &arguments.state,
        process,
        &vmm.binary,
    )
    .map_err(|error| error.to_string())?;
    let service = MigrationService::prepare(plan, arguments.side, reservation)
        .map_err(|error| error.to_string())?;
    Ok((service, secret))
}

fn execute(
    service: &mut MigrationService<OperatorReservation>,
    arguments: &arguments::Arguments,
    secret: &[u8; KEY_BYTES],
) -> Result<BridgeOutcome, String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("runtime: {error}"))?;
    runtime.block_on(async {
        let (cancel, cancelled) = watch::channel(false);
        let signals = tokio::spawn(cancel_on_signal(cancel));
        let outcome = match arguments.side {
            Side::Target => {
                let handoff = arguments.handoff.clone();
                service
                    .serve_target(
                        secret,
                        arguments.bind,
                        |endpoint| publish(&handoff, endpoint),
                        cancelled,
                    )
                    .await
            }
            Side::Source => {
                let handoff = handoff(&arguments.handoff).map_err(|error| error.to_string())?;
                service
                    .send_source(secret, arguments.bind, handoff, cancelled)
                    .await
            }
        };
        signals.abort();
        outcome.map_err(|error| error.to_string())
    })
}

/// SIGINT or SIGTERM cancels the operation while its future keeps running to
/// bounded terminal evidence.
async fn cancel_on_signal(cancel: watch::Sender<bool>) {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut interrupt), Ok(mut terminate)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) else {
        return;
    };
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
    let _sent = cancel.send(true);
}

fn bounded(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT_BYTES + OVERFLOW_PROBE_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(format!(
            "{} exceeds {MAX_DOCUMENT_BYTES} bytes",
            path.display()
        ));
    }
    Ok(bytes)
}

fn document(path: &Path) -> Result<MigrationBridgePlan, String> {
    serde_json::from_slice(&bounded(path)?).map_err(|error| format!("{}: {error}", path.display()))
}

/// `public-key KEY`: print the plan's `{"id": [...]}` endpoint and its
/// EndpointId for one host key. Reads nothing else and has no effect.
fn public_key(path: Option<String>, extra: Option<String>) -> Result<i32, String> {
    let (Some(path), None) = (path, extra) else {
        return Err("usage: kiln-migration-bridge public-key KEY".to_owned());
    };
    let public = iroh::SecretKey::from_bytes(&key(Path::new(&path))?).public();
    println!(
        "{}",
        serde_json::json!({"id": public.as_bytes(), "endpoint_id": public.to_string()})
    );
    Ok(0)
}

/// Raw 32-byte Iroh secret key, owned by this user with no group/other access.
fn key(path: &Path) -> Result<[u8; KEY_BYTES], String> {
    let metadata =
        std::fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & GROUP_OTHER_BITS != 0
    {
        return Err(format!(
            "{} must be owned by this user with mode 0600",
            path.display()
        ));
    }
    <[u8; KEY_BYTES]>::try_from(bounded(path)?.as_slice())
        .map_err(|_| format!("{} must hold exactly {KEY_BYTES} raw bytes", path.display()))
}

pub(crate) fn create(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn publish(
    path: &Path,
    endpoint: &molten::fabric_transport::Endpoint,
) -> Result<(), kiln_migration_bridge::BridgeError> {
    let refuse = |error: String| kiln_migration_bridge::BridgeError::Denied(error);
    let bytes = molten::preserves_rail::canonical_bytes(&endpoint.value)
        .map_err(|error| refuse(format!("{error:?}")))?;
    create(path, &bytes).map_err(refuse)?;
    println!("READY handoff={}", path.display());
    Ok(())
}

fn handoff(
    path: &Path,
) -> Result<molten::fabric_transport::Endpoint, kiln_migration_bridge::BridgeError> {
    let refuse = |error: String| kiln_migration_bridge::BridgeError::Denied(error);
    let bytes = bounded(path).map_err(refuse)?;
    let value = molten::preserves_rail::parse_canonical_bytes(&bytes)
        .map_err(|error| refuse(format!("{error:?}")))?;
    if molten::preserves_rail::canonical_bytes(&value)
        .map_err(|error| refuse(format!("{error:?}")))?
        != bytes
    {
        return Err(refuse("handoff is not canonical".to_owned()));
    }
    molten::fabric_transport::parse_endpoint(&value).map_err(|error| refuse(format!("{error:?}")))
}
