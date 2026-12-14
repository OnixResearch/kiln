//! Gitea/Forgejo SecretSpec credential resolution, backed by [`kiln_forge_shell`].

// r[impl kiln.gitea.secrets]
kiln_forge_shell::define_forge_secret!(prefix: "gitea");

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.gitea.secrets]
    #[test]
    fn gitea_secret_adapter_enforces_prefix_bounds_drift_and_redaction() {
        kiln_forge_shell::test_suites::secret::verify_forge_secret_adapter(
            "gitea",
            "GITEA_TOKEN",
            ResolvedSecret::from_bytes,
            admit_secret_reference,
            resolve_secret,
        );
    }
}
