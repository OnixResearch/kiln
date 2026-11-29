//! Host prerequisites for carrying a real Cloud Hypervisor v54 migration.
//!
//! Missing prerequisites print an explicit `SKIP` and exit 77 without any
//! socket, network or ledger effect; `KILN_MICROVM_REQUIRED=1` turns the same
//! condition into a failure, as in Kiln's KVM test harnesses.
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) const REQUIRED_VMM_VERSION: &str = "cloud-hypervisor v54.0.0";
const KVM_DEVICE: &str = "/dev/kvm";
const NIX_STORE_PREFIX: &str = "/nix/store/";

#[derive(Debug)]
pub(super) struct Vmm {
    pub(super) binary: PathBuf,
    pub(super) version: String,
    pub(super) uid: u32,
    pub(super) pid: u32,
}

/// `Err` names the first missing prerequisite.
pub(super) fn check(binary: &Path, pid: u32) -> Result<Vmm, String> {
    let kvm = std::fs::metadata(KVM_DEVICE).map_err(|error| format!("{KVM_DEVICE}: {error}"))?;
    if !kvm.file_type().is_char_device() {
        return Err(format!("{KVM_DEVICE} is not a character device"));
    }
    let binary = std::fs::canonicalize(binary)
        .map_err(|error| format!("VMM binary {}: {error}", binary.display()))?;
    if !binary.starts_with(NIX_STORE_PREFIX) {
        return Err(format!(
            "VMM binary {} is not an immutable store path",
            binary.display()
        ));
    }
    let output = Command::new(&binary)
        .arg("--version")
        .output()
        .map_err(|error| format!("run {} --version: {error}", binary.display()))?;
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || version != REQUIRED_VMM_VERSION {
        return Err(format!(
            "VMM reports {version:?}, not {REQUIRED_VMM_VERSION:?}"
        ));
    }
    let process = PathBuf::from(format!("/proc/{pid}"));
    let running = std::fs::canonicalize(process.join("exe"))
        .map_err(|error| format!("VMM process {pid}: {error}"))?;
    if running != binary {
        return Err(format!(
            "VMM process {pid} runs {}, not {}",
            running.display(),
            binary.display()
        ));
    }
    let uid = std::fs::metadata(&process)
        .map_err(|error| format!("VMM process {pid}: {error}"))?
        .uid();
    Ok(Vmm {
        binary,
        version,
        uid,
        pid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_mutable_or_wrong_vmm_binaries() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let binary = directory.path().join("cloud-hypervisor");
        std::fs::write(&binary, b"#!/bin/sh\necho cloud-hypervisor v54.0.0\n")?;
        // Either the host lacks KVM or the binary is not an immutable store
        // path; both are named prerequisites, never a run.
        assert!(check(&binary, std::process::id()).is_err());
        assert!(
            check(
                Path::new("/nonexistent/cloud-hypervisor"),
                std::process::id()
            )
            .is_err()
        );
        Ok(())
    }
}
