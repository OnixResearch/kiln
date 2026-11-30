//! GitHub SecretSpec credential resolution, backed by [`kiln_forge_shell`].

use kiln_provider_api::PortResult;

pub use kiln_forge_shell::SecretReference;

const PREFIX: &str = "github";

/// Owned, redacted material; deliberately neither Clone nor serializable.
#[derive(Debug)]
pub struct ResolvedSecret(kiln_forge_shell::ResolvedSecret);

impl ResolvedSecret {
    pub fn from_bytes(bytes: Vec<u8>) -> PortResult<Self> {
        kiln_forge_shell::ResolvedSecret::from_bytes_for(PREFIX, bytes).map(Self)
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    pub fn as_str(&self) -> PortResult<&str> {
        self.0.as_str_for(PREFIX)
    }
}

// r[impl kiln.github.secrets]
pub fn admit_secret_reference(reference: &SecretReference) -> PortResult<()> {
    kiln_forge_shell::admit_secret_reference(PREFIX, reference)
}

// r[impl kiln.github.secrets]
pub fn resolve_secret(reference: &SecretReference, reason: &str) -> PortResult<ResolvedSecret> {
    kiln_forge_shell::resolve_secret(PREFIX, reference, reason).map(ResolvedSecret)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use kiln_provider_api::PortFailure;

    use super::*;

    fn resolver(script: &str) -> (tempfile::TempDir, SecretReference) {
        let root = tempfile::tempdir()
            .unwrap_or_else(|_| unreachable!("fixture temporary directory is available"));
        let program_path = PathBuf::from("/bin/sh");
        std::fs::write(root.path().join("get"), script)
            .unwrap_or_else(|_| unreachable!("fixture SecretSpec protocol script is written"));
        let executable = std::fs::read(&program_path)
            .unwrap_or_else(|_| unreachable!("fixture immutable interpreter is readable"));
        let reference = SecretReference {
            program_path,
            program_blake3: blake3::hash(&executable).to_hex().to_string(),
            project_root: root.path().to_owned(),
            profile: "ci".into(),
            provider: Some("fixture".into()),
            secret_key: "GITHUB_TOKEN".into(),
        };
        (root, reference)
    }

    // r[verify kiln.github.secrets]
    #[test]
    fn declared_resolution_checks_arguments_and_clears_environment() {
        let (_root, reference) = resolver(
            "#!/bin/sh\n[ -z \"$HOME\" ] || exit 1\n[ \"$0 $*\" = 'get GITHUB_TOKEN --profile ci --provider fixture --reason fixture access' ] || exit 2\nprintf 'fixture-token\\n'\n",
        );
        assert_eq!(
            resolve_secret(&reference, "fixture access")
                .unwrap_or_else(|_| unreachable!(
                    "pinned fixture resolver returns its declared secret"
                ))
                .as_bytes(),
            b"fixture-token"
        );
    }

    // r[verify kiln.github.secrets]
    #[test]
    fn drift_failures_and_malformed_output_are_redacted() {
        let (_root, mut reference) = resolver("#!/bin/sh\nprintf 'private-value\\n' >&2\nexit 1\n");
        let error = resolve_secret(&reference, "fixture")
            .err()
            .unwrap_or_else(|| unreachable!("fixture operation must fail"));
        assert!(!format!("{error:?}").contains("private-value"));
        reference.program_blake3 = "0".repeat(64);
        assert!(matches!(
            resolve_secret(&reference, "fixture"),
            Err(PortFailure::Domain(_))
        ));
        let (_root, reference) = resolver("#!/bin/sh\nprintf 'bad token\\n'\n");
        assert!(resolve_secret(&reference, "fixture").is_err());
        let (_root, reference) =
            resolver("#!/bin/sh\ni=0; while [ $i -lt 5000 ]; do printf x; i=$((i+1)); done\n");
        assert!(resolve_secret(&reference, "fixture").is_err());
    }

    #[test]
    fn secret_values_reject_header_injection_and_invalid_encoding() {
        for bytes in [
            vec![],
            vec![0xff],
            b"token\r\nAuthorization: other".to_vec(),
            vec![b'x'; 4097],
        ] {
            assert!(ResolvedSecret::from_bytes(bytes).is_err());
        }
    }

    // r[verify kiln.github.secrets]
    #[test]
    fn debug_discloses_neither_secret_material_nor_secret_length() {
        let short = ResolvedSecret::from_bytes(b"private-short-token".to_vec())
            .unwrap_or_else(|_| unreachable!("fixture secret is admitted"));
        let long = ResolvedSecret::from_bytes(b"private-much-longer-token-material".to_vec())
            .unwrap_or_else(|_| unreachable!("fixture secret is admitted"));
        let short_debug = format!("{short:?}");
        assert!(
            !short_debug.contains(
                short
                    .as_str()
                    .unwrap_or_else(|_| unreachable!("admitted fixture secret is UTF-8"))
            )
        );
        assert_eq!(short_debug, format!("{long:?}"));
    }
}
