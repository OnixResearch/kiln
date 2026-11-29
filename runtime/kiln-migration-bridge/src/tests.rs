//! Positive and negative bridge behavior over real Aspen direct-stream
//! endpoints on explicit loopback, with real protected Unix sockets. The
//! test process plays both Cloud Hypervisor peers, so these are byte-stream
//! fixtures, not VMM or two-host evidence.
use std::error::Error;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use kiln_microvm::bridge::{BRIDGE_SCHEMA, BridgeExpectation, MigrationBridgePlan};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{oneshot, watch};

use crate::protected::{LocalSocket, effective_uid};
use crate::qualification::{OperatorReservation, REVOCATION_FILE};
use crate::{
    BridgeError, BridgeOutcome, DirectMigrationProfile, LocalProcess, MigrationReservation,
    MigrationService, Side, Verdict,
};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const SOURCE_SECRET: [u8; 32] = [0x29; 32];
const TARGET_SECRET: [u8; 32] = [0x47; 32];
const OTHER_SECRET: [u8; 32] = [0x65; 32];
/// Larger than one direct frame, so each message spans several DATA frames.
const MESSAGE_BYTES: usize = 1_572_864;
const ROUNDS: u8 = 3;
const RESPONSE: &[u8; 16] = b"KILN-CH-RESPONSE";
const STREAM_BYTES: u64 = 8 * 1_048_576;
const DEADLINE_MS: u64 = 20_000;
const SHORT_DEADLINE_MS: u64 = 3_000;
const OVERSIZED_DEADLINE_MS: u64 = 300_001;
const LOOPBACK: &str = "127.0.0.1:0";
const PRIVATE_MODE: u32 = 0o700;
const SHARED_MODE: u32 = 0o755;

struct Fixture {
    _root: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        let path = std::fs::canonicalize(root.path())?;
        for name in ["source", "target", "source-state", "target-state"] {
            std::fs::DirBuilder::new()
                .mode(PRIVATE_MODE)
                .create(path.join(name))?;
        }
        Ok(Self {
            _root: root,
            root: path,
        })
    }

    fn socket(&self, side: Side) -> PathBuf {
        self.root.join(side.as_str()).join("migration.sock")
    }

    fn state(&self, side: Side) -> PathBuf {
        self.root.join(format!("{}-state", side.as_str()))
    }

    fn plan(&self, deadline_ms: u64) -> TestResult<MigrationBridgePlan> {
        Ok(serde_json::from_value(serde_json::json!({
            "schema": BRIDGE_SCHEMA,
            "operation": "1".repeat(64),
            "session": "2".repeat(64),
            "execution": "5".repeat(64),
            "vm": "6".repeat(64),
            "attempt": "3".repeat(64),
            "fence": 7,
            "checkpoint": "4".repeat(64),
            "source": {"host": "host-a", "generation": 1},
            "target": {"host": "host-b", "generation": 2},
            "source_endpoint": {"id": public(&SOURCE_SECRET)},
            "target_endpoint": {"id": public(&TARGET_SECRET)},
            "source_socket": self.socket(Side::Source),
            "target_socket": self.socket(Side::Target),
            "protocol_generation": 1,
            "memory_mode": "precopy",
            "max_connections": 1,
            "max_stream_bytes": STREAM_BYTES,
            "deadline_ms": deadline_ms,
        }))?)
    }

    fn reservation(
        &self,
        plan: &MigrationBridgePlan,
        side: Side,
    ) -> TestResult<OperatorReservation> {
        Ok(OperatorReservation::open(
            plan,
            side,
            &self.state(side),
            this_process(),
            &std::env::current_exe()?,
        )?)
    }

    fn service(
        &self,
        plan: &MigrationBridgePlan,
        side: Side,
    ) -> TestResult<MigrationService<OperatorReservation>> {
        Ok(MigrationService::prepare(
            plan.clone(),
            side,
            self.reservation(plan, side)?,
        )?)
    }

    /// The destination VMM's `receive-migration` listener.
    fn target_vmm_listener(&self) -> TestResult<UnixListener> {
        let path = self.socket(Side::Target);
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }
}

fn public(secret: &[u8; 32]) -> Vec<u8> {
    iroh::SecretKey::from_bytes(secret)
        .public()
        .as_bytes()
        .to_vec()
}

fn this_process() -> LocalProcess {
    LocalProcess {
        uid: effective_uid(),
        pid: std::process::id(),
    }
}

fn message(round: u8) -> Vec<u8> {
    vec![round.wrapping_add(0x5a); MESSAGE_BYTES]
}

fn failure(message: &str) -> std::io::Error {
    std::io::Error::other(message.to_owned())
}

/// Source VMM: request/response rounds, then half-close and await EOF.
async fn source_vmm(path: PathBuf) -> std::io::Result<Vec<u8>> {
    let mut socket = UnixStream::connect(&path).await?;
    let mut responses = Vec::new();
    for round in 0..ROUNDS {
        socket.write_all(&message(round)).await?;
        let mut response = [0_u8; RESPONSE.len()];
        socket.read_exact(&mut response).await?;
        responses.extend_from_slice(&response);
    }
    socket.shutdown().await?;
    let mut tail = Vec::new();
    socket.read_to_end(&mut tail).await?;
    if !tail.is_empty() {
        return Err(failure("source VMM saw trailing bytes"));
    }
    Ok(responses)
}

/// Destination VMM: verify each request, run `after` once per round, answer.
async fn target_vmm(listener: UnixListener, after: impl Fn(u8)) -> std::io::Result<u64> {
    let (mut socket, _) = listener.accept().await?;
    let mut received = 0_u64;
    for round in 0..ROUNDS {
        let mut buffer = vec![0_u8; MESSAGE_BYTES];
        socket.read_exact(&mut buffer).await?;
        if buffer != message(round) {
            return Err(failure("destination VMM saw changed bytes"));
        }
        received += MESSAGE_BYTES as u64;
        after(round);
        socket.write_all(RESPONSE).await?;
    }
    let mut tail = Vec::new();
    socket.read_to_end(&mut tail).await?;
    if !tail.is_empty() {
        return Err(failure("destination VMM saw trailing bytes"));
    }
    socket.shutdown().await?;
    Ok(received)
}

type Outcome = Result<BridgeOutcome, BridgeError>;

/// Drive both bridge ends; the target publishes its handoff to the source.
async fn bridge<S, T>(
    source: &mut MigrationService<S>,
    target: &mut MigrationService<T>,
    source_secret: [u8; 32],
    cancel: (watch::Receiver<bool>, watch::Receiver<bool>),
) -> TestResult<(Outcome, Outcome)>
where
    S: MigrationReservation + Send,
    T: MigrationReservation + Send,
{
    let (handoff_sender, handoff_receiver) = oneshot::channel();
    let bind = LOOPBACK.parse()?;
    let target_run = target.serve_target(
        &TARGET_SECRET,
        bind,
        move |endpoint| {
            handoff_sender
                .send(endpoint.clone())
                .map_err(|_| BridgeError::Denied("handoff receiver dropped".to_owned()))
        },
        cancel.1,
    );
    let source_run = async {
        let handoff = handoff_receiver
            .await
            .map_err(|_| BridgeError::Denied("handoff never published".to_owned()))?;
        source
            .send_source(&source_secret, bind, handoff, cancel.0)
            .await
    };
    Ok(tokio::join!(source_run, target_run))
}

fn never() -> TestResult<(watch::Sender<bool>, watch::Receiver<bool>)> {
    Ok(watch::channel(false))
}

fn verdict(outcome: &Outcome) -> Option<Verdict> {
    outcome.as_ref().ok().map(|outcome| outcome.verdict)
}

fn marker_count(state: &Path, prefix: &str) -> TestResult<usize> {
    Ok(std::fs::read_dir(state)?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        .count())
}

mod admission;
mod faults;
mod stream;
