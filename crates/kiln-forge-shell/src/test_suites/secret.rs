//! Shared forge secret-adapter test suite helpers.

use std::path::PathBuf;

use kiln_provider_api::{PortFailure, PortResult};

use crate::SecretReference;

/// Verify prefix-scoped rejection of malformed secrets, constant-redaction
/// `Debug` output, and executable BLAKE3 drift detection on a forge's secret
/// module surface.
pub fn verify_forge_secret_adapter<S: std::fmt::Debug>(
    prefix: &str,
    secret_key: &str,
    from_bytes: fn(Vec<u8>) -> PortResult<S>,
    admit_ref: fn(&SecretReference) -> PortResult<()>,
    resolve: fn(&SecretReference, &str) -> PortResult<S>,
) {
    let expected_value_code = format!("{prefix}_secret_value");
    let expected_drift_code = format!("{prefix}_secret_drift");
    for bad in [
        vec![],
        vec![0xff],
        b"token\r\nAuthorization: other".to_vec(),
        vec![b'x'; 4_097],
    ] {
        let err = from_bytes(bad)
            .err()
            .unwrap_or_else(|| unreachable!("invalid {prefix} secret must be rejected"));
        assert!(matches!(
            err,
            PortFailure::Domain(ref diagnostic) if diagnostic.code == expected_value_code
        ));
    }

    let short_raw = format!("{prefix}-short");
    let long_raw = format!("{prefix}-much-longer-token-material");
    let short = from_bytes(short_raw.as_bytes().to_vec())
        .unwrap_or_else(|_| unreachable!("fixture secret is admitted"));
    let long = from_bytes(long_raw.as_bytes().to_vec())
        .unwrap_or_else(|_| unreachable!("fixture secret is admitted"));
    let short_debug = format!("{short:?}");
    assert!(!short_debug.contains(&short_raw));
    assert_eq!(short_debug, format!("{long:?}"));

    let exe =
        std::env::current_exe().unwrap_or_else(|_| unreachable!("test executable is available"));
    let drifted = SecretReference {
        program_path: exe,
        program_blake3: "0".repeat(64),
        project_root: PathBuf::from("/"),
        profile: "ci".into(),
        provider: Some("fixture".into()),
        secret_key: secret_key.into(),
    };
    assert!(admit_ref(&drifted).is_ok());
    assert!(matches!(
        resolve(&drifted, &format!("{prefix} fixture")),
        Err(PortFailure::Domain(ref diagnostic)) if diagnostic.code == expected_drift_code
    ));
}
