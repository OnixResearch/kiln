//! GitHub SecretSpec credential resolution, backed by [`kiln_forge_shell`].

// r[impl kiln.github.secrets]
kiln_forge_shell::define_forge_secret!(prefix: "github");

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.github.secrets]
    #[test]
    fn github_secret_adapter_enforces_prefix_bounds_drift_and_redaction() {
        kiln_forge_shell::test_suites::secret::verify_forge_secret_adapter(
            "github",
            "GITHUB_TOKEN",
            ResolvedSecret::from_bytes,
            admit_secret_reference,
            resolve_secret,
        );
    }
}
