//! GitHub SecretSpec credential resolution, backed by [`kiln_forge_shell`].

// r[impl kiln.github.secrets]
kiln_forge_shell::define_forge_secret!(prefix: "github");

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use kiln_provider_api::PortFailure;

    use super::*;

    // r[verify kiln.github.secrets]
    #[test]
    fn github_secret_adapter_enforces_prefix_bounds_drift_and_redaction() {
        for bad in [
            vec![],
            vec![0xff],
            b"token\r\nAuthorization: other".to_vec(),
            vec![b'x'; 4097],
        ] {
            let err = ResolvedSecret::from_bytes(bad)
                .err()
                .unwrap_or_else(|| unreachable!("invalid github secret must be rejected"));
            assert!(matches!(err, PortFailure::Domain(ref d) if d.code == "github_secret_value"));
        }

        let short = ResolvedSecret::from_bytes(b"github-short".to_vec())
            .unwrap_or_else(|_| unreachable!("fixture secret is admitted"));
        let long = ResolvedSecret::from_bytes(b"github-much-longer-token-material".to_vec())
            .unwrap_or_else(|_| unreachable!("fixture secret is admitted"));
        let short_debug = format!("{short:?}");
        assert!(!short_debug.contains("github-short"));
        assert_eq!(short_debug, format!("{long:?}"));

        let exe = std::env::current_exe()
            .unwrap_or_else(|_| unreachable!("test executable path is available"));
        let drifted = SecretReference {
            program_path: exe,
            program_blake3: "0".repeat(64),
            project_root: PathBuf::from("/"),
            profile: "ci".into(),
            provider: Some("fixture".into()),
            secret_key: "GITHUB_TOKEN".into(),
        };
        assert!(admit_secret_reference(&drifted).is_ok());
        assert!(matches!(
            resolve_secret(&drifted, "github fixture"),
            Err(PortFailure::Domain(ref d)) if d.code == "github_secret_drift"
        ));
    }
}
