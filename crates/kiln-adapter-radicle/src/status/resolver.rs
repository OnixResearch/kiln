use std::path::PathBuf;

use kiln_forge_shell::{SecretReference, resolve_secret};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use kiln_types::Diagnostic;

use super::profile::{PinnedSecretSpecExecutable, SecretSpecDeclaration};
use super::secret::ResolvedSigner;

const SECRET_PREFIX: &str = "radicle_status";

/// Resolves the declared SecretSpec secret into signer material.
///
/// The resolver runs the pinned `secretspec` executable through
/// [`kiln_forge_shell::resolve_secret`] (backed by Bounded Exec with a cleared
/// environment and zeroized output buffers). It is fail-closed: identity drift,
/// provider failure, or a malformed value denies the effect before signing.
/// Resolved values live only in memory.
pub struct SignerResolver {
    declaration: SecretSpecDeclaration,
    executable: PathBuf,
    expected_blake3: String,
}

impl std::fmt::Debug for SignerResolver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SignerResolver")
            .field("declaration", &self.declaration)
            .field("executable", &self.executable)
            .field("expected_blake3", &self.expected_blake3)
            .finish_non_exhaustive()
    }
}

impl SignerResolver {
    pub(crate) fn from_pinned(
        declaration: &SecretSpecDeclaration,
        executable: &PinnedSecretSpecExecutable,
    ) -> Self {
        Self::new(
            declaration.clone(),
            executable.path.clone(),
            executable.blake3.clone(),
        )
    }

    pub fn new(
        declaration: SecretSpecDeclaration,
        executable: PathBuf,
        expected_blake3: String,
    ) -> Self {
        Self {
            declaration,
            executable,
            expected_blake3,
        }
    }

    #[must_use]
    pub const fn declaration(&self) -> &SecretSpecDeclaration {
        &self.declaration
    }

    // r[impl kiln.radicle.status_signer.scenario.resolved]
    // r[impl kiln.radicle.status_signer.scenario.missing]
    /// Resolve the declared secret through the pinned SecretSpec executable.
    /// `reason` is passed to `--reason` for provider audit trails.
    pub fn resolve(&self, reason: &str) -> PortResult<ResolvedSigner> {
        let reference = SecretReference {
            program_path: self.executable.clone(),
            program_blake3: self.expected_blake3.clone(),
            project_root: self.declaration.project_root.clone(),
            profile: self.declaration.profile.clone(),
            provider: self.declaration.provider.clone(),
            secret_key: self.declaration.secret_key.clone(),
        };
        let resolved =
            resolve_secret(SECRET_PREFIX, &reference, reason).map_err(map_forge_secret_failure)?;
        let secret = resolved
            .as_str_for(SECRET_PREFIX)
            .map_err(map_forge_secret_failure)?;
        ResolvedSigner::from_resolved_secret(secret).map_err(PortFailure::Domain)
    }
}

fn map_forge_secret_failure(failure: PortFailure) -> PortFailure {
    match failure {
        PortFailure::Domain(diagnostic) => match diagnostic.code.as_str() {
            "radicle_status_secret_reason" => PortFailure::Domain(Diagnostic::new(
                "radicle_status_signer_reason",
                "radicle_status.signer",
                "SecretSpec access requires a bounded non-empty reason",
            )),
            "radicle_status_secret_drift" => PortFailure::Domain(Diagnostic::new(
                "radicle_status_executable_drift",
                "radicle_status.executable",
                "SecretSpec executable identity differs from the pinned BLAKE3",
            )),
            "radicle_status_secret_unresolved"
            | "radicle_status_secret_value"
            | "radicle_status_secret_reference" => PortFailure::Domain(Diagnostic::new(
                "radicle_status_signer_unresolved",
                "radicle_status.signer",
                "SecretSpec did not resolve the declared signer secret",
            )),
            "radicle_status_secret_encoding" => PortFailure::Domain(Diagnostic::new(
                "radicle_status_secret_encoding",
                "radicle_status.signer",
                "SecretSpec output was not valid UTF-8",
            )),
            _ => PortFailure::Domain(diagnostic),
        },
        PortFailure::TimedOut(_) => PortFailure::Domain(Diagnostic::new(
            "radicle_status_signer_timeout",
            "radicle_status.signer",
            "SecretSpec resolution exceeded its named deadline",
        )),
        PortFailure::Infrastructure(infrastructure) => match infrastructure.code.as_str() {
            "radicle_status_secret_executable" => PortFailure::Domain(Diagnostic::new(
                "radicle_status_executable_missing",
                "radicle_status.executable",
                "The pinned SecretSpec executable could not be opened or read",
            )),
            "radicle_status_secret_policy" => PortFailure::Domain(Diagnostic::new(
                "radicle_status_process_policy",
                "radicle_status.signer",
                "SecretSpec resolution outcome policy was invalid",
            )),
            "radicle_status_secret_process" => PortFailure::Infrastructure(InfrastructureFailure {
                code: "radicle_status_process_start".to_string(),
                message: infrastructure.message,
            }),
            _ => PortFailure::Infrastructure(infrastructure),
        },
        other => other,
    }
}
