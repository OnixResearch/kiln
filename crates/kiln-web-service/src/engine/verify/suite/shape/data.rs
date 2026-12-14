//! Frozen VerificationProfile JSON configuration fixtures.

fn build_profile(
    dependent_kind: &str,
    dependent_artifact: &str,
    cairn: serde_json::Value,
) -> Result<kiln_implementer::verification::VerificationProfile, String> {
    let mut profile: kiln_implementer::verification::VerificationProfile =
        serde_json::from_value(serde_json::json!({
            "schema": "kiln.verification-profile.v1",
            "repository": "enrolled/repository",
            "toolchain": "a".repeat(64),
            "environment_identity": "b".repeat(64),
            "environment": {},
            "checks": [
                {
                    "id": "job",
                    "kind": "test",
                    "program": {
                        "path": "/nix/store/configuration-fixture/bin/check",
                        "blake3": "c".repeat(64)
                    },
                    "arguments": [],
                    "prerequisites": [],
                    "acceptance": ["case"],
                    "artifacts": ["result"],
                    "timeout_ms": 1000
                },
                {
                    "id": "dependent",
                    "kind": dependent_kind,
                    "program": {
                        "path": "/nix/store/configuration-fixture/bin/check",
                        "blake3": "c".repeat(64)
                    },
                    "arguments": [],
                    "prerequisites": ["job"],
                    "acceptance": ["case"],
                    "artifacts": [dependent_artifact],
                    "timeout_ms": 1000
                }
            ],
            "reproducer": null,
            "protected_paths": ["requirements"],
            "allow_already_satisfied": false,
            "cairn": cairn
        }))
        .map_err(crate::engine::verify::proof::debug_text)?;
    // These are configuration fixtures only; no immutable executable/material
    // is read and no successful completion or process execution is claimed.
    profile.toolchain = profile.derived_toolchain_identity()?;
    profile.environment_identity = profile.derived_environment_identity()?;
    Ok(profile)
}

pub(super) fn cairn_profile() -> Result<kiln_implementer::verification::VerificationProfile, String>
{
    build_profile(
        "lint",
        "lint-result",
        serde_json::json!({
            "aliases": [],
            "contract": {},
            "registry": {
                "path": "/nix/store/configuration-fixture/registry.json",
                "blake3": "d".repeat(64)
            },
            "policy": {
                "path": "/nix/store/configuration-fixture/policy.json",
                "blake3": "e".repeat(64)
            }
        }),
    )
}

pub(super) fn frozen_profile(
    dependent_kind: &str,
) -> Result<kiln_implementer::verification::VerificationProfile, String> {
    build_profile(dependent_kind, "build-result", serde_json::Value::Null)
}
