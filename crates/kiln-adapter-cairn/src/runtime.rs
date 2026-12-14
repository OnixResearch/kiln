use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use bounded_exec::ExecutionLimits;
use kiln_provider_api::{
    BoundedFileHashDiagnostics, PortResult, execute_bounded_clear_process, hash_bounded_file,
};
use kiln_types::ContentId;

const CAIRN_EXECUTABLE_HASH_DIAGNOSTICS: BoundedFileHashDiagnostics = BoundedFileHashDiagnostics {
    code_prefix: "cairn_executable",
    field: "cairn.executable",
    subject: "Cairn executable",
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessInvocation {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub current_dir: PathBuf,
    pub environment: Vec<(OsString, OsString)>,
    pub limits: ExecutionLimits,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CairnProcessOutput {
    Exited {
        process_status: Option<i32>,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    TimedOut,
    Cancelled,
    OutputLimitExceeded,
    Unknown,
}

pub trait CairnRuntime {
    fn executable_identity(&self, path: &Path, max_bytes: u64) -> PortResult<ContentId>;
    fn run(&mut self, invocation: &ProcessInvocation) -> PortResult<CairnProcessOutput>;
    fn run_with_cancellation(
        &mut self,
        invocation: &ProcessInvocation,
        cancellation: &AtomicBool,
    ) -> PortResult<CairnProcessOutput>;
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BoundedCairnRuntime;

impl CairnRuntime for BoundedCairnRuntime {
    fn executable_identity(&self, path: &Path, max_bytes: u64) -> PortResult<ContentId> {
        hash_bounded_file(path, max_bytes, CAIRN_EXECUTABLE_HASH_DIAGNOSTICS)
    }

    fn run(&mut self, invocation: &ProcessInvocation) -> PortResult<CairnProcessOutput> {
        execute(invocation, None)
    }

    fn run_with_cancellation(
        &mut self,
        invocation: &ProcessInvocation,
        cancellation: &AtomicBool,
    ) -> PortResult<CairnProcessOutput> {
        execute(invocation, Some(cancellation))
    }
}

fn execute(
    invocation: &ProcessInvocation,
    cancellation: Option<&AtomicBool>,
) -> PortResult<CairnProcessOutput> {
    execute_bounded_clear_process!(
        simple,
        output_type: CairnProcessOutput,
        invocation: invocation,
        cancellation: cancellation,
        policy_code: "cairn_process_policy",
        policy_field: "cairn.process",
        policy_message: "Cairn process outcome policy is invalid",
        start_code: "cairn_process_start",
        start_message: "Cairn process could not start with the admitted invocation",
    )
}
