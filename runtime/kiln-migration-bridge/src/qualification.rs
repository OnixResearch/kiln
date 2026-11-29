//! Experimental operator reservation for byte-stream qualification runs.
//!
//! It is a real single-use local ledger, not placement or resource authority:
//! the expectation is operator-supplied, consumption is a create-only fsynced
//! marker in a private state directory, revocation is the presence of a
//! `revoked` file, and currentness also requires the admitted VMM process to
//! still run the admitted executable. Receipts produced under it must keep the
//! non-claims recorded in `docs/migration-bridge.md`.
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use kiln_microvm::bridge::{BridgeExpectation, MigrationBridgePlan, admit_bridge};

use crate::protected::protected_directory;
use crate::{BridgeError, Side};
use crate::{BridgeOutcome, LocalProcess, MigrationReservation};

pub const REVOCATION_FILE: &str = "revoked";
pub const OUTCOME_SCHEMA: &str = "kiln.migration-bridge.qualification-outcome.v1";
const MARKER_MODE: u32 = 0o600;

#[derive(Debug)]
pub struct OperatorReservation {
    expected: BridgeExpectation,
    side: Side,
    state: PathBuf,
    process: LocalProcess,
    executable: PathBuf,
}

impl OperatorReservation {
    /// `state` must be a private (0700) directory owned by this user;
    /// `executable` is the admitted VMM binary the process must be running.
    pub fn open(
        expected: &MigrationBridgePlan,
        side: Side,
        state: &Path,
        process: LocalProcess,
        executable: &Path,
    ) -> Result<Self, BridgeError> {
        protected_directory(&state.join(REVOCATION_FILE))?;
        let executable = fs::canonicalize(executable)
            .map_err(|error| BridgeError::Denied(format!("VMM executable: {error}")))?;
        Ok(Self {
            expected: expectation(expected),
            side,
            state: state.to_path_buf(),
            process,
            executable,
        })
    }

    fn identity(&self, plan: &MigrationBridgePlan) -> Result<String, BridgeError> {
        Ok(admit_bridge(plan, &self.expected)
            .map_err(|error| BridgeError::Denied(format!("bridge admission: {error:?}")))?
            .as_str()
            .to_owned())
    }

    fn create(&self, name: &str, bytes: &[u8]) -> Result<(), BridgeError> {
        let path = self.state.join(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(MARKER_MODE)
            .open(&path)
            .map_err(|error| BridgeError::Denied(format!("{}: {error}", path.display())))?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| File::open(&self.state)?.sync_all())
            .map_err(|error| BridgeError::ReconcileRequired(format!("{}: {error}", path.display())))
    }
}

/// The independently resolved facts the plan must match, field by field.
#[must_use]
pub fn expectation(plan: &MigrationBridgePlan) -> BridgeExpectation {
    BridgeExpectation {
        operation: plan.operation.clone(),
        session: plan.session.clone(),
        execution: plan.execution.clone(),
        vm: plan.vm.clone(),
        attempt: plan.attempt.clone(),
        fence: plan.fence,
        checkpoint: plan.checkpoint.clone(),
        source: plan.source.clone(),
        target: plan.target.clone(),
        source_endpoint: plan.source_endpoint,
        target_endpoint: plan.target_endpoint,
        source_socket: plan.source_socket.clone(),
        target_socket: plan.target_socket.clone(),
        protocol_generation: plan.protocol_generation,
    }
}

impl MigrationReservation for OperatorReservation {
    fn expected(&self) -> BridgeExpectation {
        self.expected.clone()
    }

    fn check_current(&mut self) -> Result<(), BridgeError> {
        if self.state.join(REVOCATION_FILE).exists() {
            return Err(BridgeError::Denied(
                "operation authority revoked".to_owned(),
            ));
        }
        let running = fs::canonicalize(format!("/proc/{}/exe", self.process.pid))
            .map_err(|error| BridgeError::Denied(format!("admitted VMM process: {error}")))?;
        if running != self.executable {
            return Err(BridgeError::Denied(format!(
                "VMM process {} runs {}, not the admitted {}",
                self.process.pid,
                running.display(),
                self.executable.display()
            )));
        }
        Ok(())
    }

    fn consume(&mut self, plan: &MigrationBridgePlan) -> Result<(), BridgeError> {
        let identity = self.identity(plan)?;
        self.create(
            &format!("consumed-{}-{identity}", self.side.as_str()),
            identity.as_bytes(),
        )
    }

    fn local_process(&self) -> LocalProcess {
        self.process
    }

    fn observe(&mut self, outcome: &BridgeOutcome) -> Result<(), BridgeError> {
        let receipt = outcome.receipt.as_ref();
        let record = serde_json::json!({
            "schema": OUTCOME_SCHEMA,
            "plan_identity": outcome.plan_identity,
            "side": outcome.side.as_str(),
            "verdict": outcome.verdict.as_str(),
            "evidence_ref": receipt.map(|receipt| receipt.evidence_ref.clone()),
            "terminal": receipt.map(|receipt| receipt.terminal),
            "delivery": receipt.map(|receipt| receipt.delivery),
            "path": receipt.map(|receipt| receipt.path),
            "listener_closed": outcome.listener_closed,
            "placement_committed": outcome.placement_committed,
        });
        let bytes = serde_json::to_vec_pretty(&record)
            .map_err(|error| BridgeError::ReconcileRequired(format!("outcome record: {error}")))?;
        self.create(
            &format!(
                "outcome-{}-{}.json",
                outcome.side.as_str(),
                outcome.plan_identity
            ),
            &bytes,
        )
    }
}
