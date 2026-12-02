//! Capture of an agent's handed-off commit into an ordinary candidate.
//!
//! The commit is fetched from the session's machine into the repository's
//! trusted authority checkout under a private ref, checked to equal the
//! handed-off commit and to descend from the work's base, and exported as
//! exactly its tree into a fresh directory.

mod materialize;
mod prepare;
#[cfg(test)]
mod tests;

pub const GIT_TIMEOUT_MS: u64 = 120_000;
pub const ARCHIVE_TIMEOUT_MS: u64 = 300_000;
pub const MAX_GIT_OUTPUT_BYTES: usize = 1_024 * 1_024;
/// Largest exported commit archive.
pub const MAX_ARCHIVE_BYTES: u64 = 512 * 1_024 * 1_024;
pub const MAX_AUTHORITY_BYTES: u64 = 1_024 * 1_024;
pub const MAX_PROFILE_BYTES: u64 = 4 * 1_024 * 1_024;
/// Deadline of one configured verification or publication command.
pub const COMMAND_TIMEOUT_MS: u64 = 2 * 60 * 60 * 1_000;
pub const MAX_COMMAND_OUTPUT_BYTES: usize = 4 * 1_024 * 1_024;
/// Private namespace holding fetched handoff commits in the authority repository.
pub const HANDOFF_REF_PREFIX: &str = "refs/kiln/fleet-handoffs/";
/// Private namespace holding fetched Git AI notes refs when preservation is enabled.
pub const HANDOFF_NOTES_REF_PREFIX: &str = "refs/kiln/fleet-handoff-notes/";
pub const ARCHIVE_FILE: &str = "candidate.tar";
pub const TREE_DIRECTORY: &str = "tree";
pub const RECEIPT_FILE: &str = "receipt.json";
pub const HANDOFF_FILE: &str = "handoff.json";

/// `git archive` writes entries with this umask, so files carry exactly 0644
/// or 0755, the only modes materialization admits.
pub const ARCHIVE_UMASK: &str = "tar.umask=0022";

/// Fixed environment added to every git child: never prompt, and run ssh
/// in batch mode so a missing key fails instead of waiting.
pub const GIT_FIXED_ENVIRONMENT: [(&str, &str); 2] = [
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_SSH_COMMAND", "ssh -o BatchMode=yes"),
];

/// Where a handoff is fetched from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffSource {
    /// A local path on the coordinator, or `<ssh_target>:<path>`.
    pub location: String,
    pub branch: String,
    pub commit: String,
    pub session: kiln_types::ContentId,
}

/// State of optional Git AI authorship note preservation prepared for one handoff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreparedGitAiNote {
    Disabled,
    Absent,
    Valid {
        source_commit: String,
        log: kiln_fleet_core::GitAiAuthorshipLog,
    },
    Incompatible {
        reason: String,
    },
}

/// A fetched, exported and receipted handoff, ready for materialization.
#[derive(Debug)]
pub struct Prepared {
    pub directory: std::path::PathBuf,
    pub candidate_root: std::path::PathBuf,
    pub receipt: kiln_implementer::verification::HerdrCandidateReceipt,
    pub receipt_bytes: Vec<u8>,
    pub authority: kiln_implementer::verification::VerifierAuthority,
    pub authority_path: std::path::PathBuf,
    pub profile: kiln_implementer::verification::VerificationProfile,
    pub profile_path: std::path::PathBuf,
    pub handoff_path: std::path::PathBuf,
    pub git_ai_note: PreparedGitAiNote,
}

/// Values for the argv placeholders.
#[derive(Clone, Debug)]
pub struct Placeholders {
    pub attempt: String,
    pub fence: u64,
    pub verification_profile: std::path::PathBuf,
    pub authority: std::path::PathBuf,
    pub handoff: std::path::PathBuf,
    pub repository: String,
}

/// The capture shell for one configuration.
#[derive(Clone, Debug)]
pub struct Capturer {
    pub(super) capture: crate::config::CaptureConfig,
    pub(super) environment: Vec<(std::ffi::OsString, std::ffi::OsString)>,
}

impl Capturer {
    /// `environment` is the explicit child environment (HOME, PATH and, for
    /// git over ssh, SSH_AUTH_SOCK).
    #[must_use]
    pub fn new(
        capture: crate::config::CaptureConfig,
        environment: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    ) -> Self {
        Self {
            capture,
            environment,
        }
    }

    pub(super) fn git(&self, directory: &std::path::Path, timeout_ms: u64) -> crate::exec::Child {
        let mut child = crate::exec::Child::new(
            &self.capture.git,
            directory,
            timeout_ms,
            MAX_GIT_OUTPUT_BYTES,
        );
        for (name, value) in &self.environment {
            child = child.env(name.clone(), value.clone());
        }
        for (name, value) in GIT_FIXED_ENVIRONMENT {
            child = child.env(name, value);
        }
        child.arg("-C").arg(directory)
    }

    pub(super) fn git_text(
        &self,
        directory: &std::path::Path,
        args: &[&str],
    ) -> Result<String, String> {
        self.git(directory, GIT_TIMEOUT_MS)
            .args(args.iter().copied())
            .run()?
            .require_success()?
            .stdout_text()
    }
}

/// Substitute whole-argument placeholders.
#[must_use]
pub fn substitute(
    argv: &[String],
    config: &crate::config::FleetConfig,
    values: &Placeholders,
) -> Vec<String> {
    argv.iter()
        .map(|argument| match argument.as_str() {
            "{attempt}" => values.attempt.clone(),
            "{fence}" => values.fence.to_string(),
            "{database}" => config.implementer.database.display().to_string(),
            "{enrollment}" => config.implementer.enrollment.display().to_string(),
            "{verification_profile}" => values.verification_profile.display().to_string(),
            "{authority}" => values.authority.display().to_string(),
            "{handoff}" => values.handoff.display().to_string(),
            "{repository}" => values.repository.clone(),
            other => other.to_owned(),
        })
        .collect()
}
