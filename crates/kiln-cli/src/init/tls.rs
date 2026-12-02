use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

const OPENSSL_TIMEOUT_MS: u64 = 15_000;
const OPENSSL_POLL_MS: u64 = 25;
const OPENSSL_TEARDOWN_MS: u64 = 2_000;
const OPENSSL_STDIN_BYTES: usize = 1_024;
const OPENSSL_STDOUT_BYTES: usize = 16_384;
const OPENSSL_STDERR_BYTES: usize = 16_384;

pub(crate) fn write_new_file(
    path: &std::path::Path,
    bytes: &[u8],
    mode: u32,
) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .map_err(|error| format!("failed to create {}: {error}", path.display()))?;
    file.write_all(bytes)
        .map_err(|error| format!("failed to write {}: {error}", path.display()))?;
    file.sync_all()
        .map_err(|error| format!("failed to sync {}: {error}", path.display()))?;
    Ok(())
}

pub(crate) fn generate_local_certificate(
    openssl_exe: &std::path::Path,
    out_abs: &std::path::Path,
    cert_path: &std::path::Path,
    key_path: &std::path::Path,
) -> Result<(), String> {
    let args = vec![
        std::ffi::OsString::from("req"),
        std::ffi::OsString::from("-x509"),
        std::ffi::OsString::from("-newkey"),
        std::ffi::OsString::from("ec"),
        std::ffi::OsString::from("-pkeyopt"),
        std::ffi::OsString::from("ec_paramgen_curve:prime256v1"),
        std::ffi::OsString::from("-nodes"),
        std::ffi::OsString::from("-keyout"),
        key_path.as_os_str().to_os_string(),
        std::ffi::OsString::from("-out"),
        cert_path.as_os_str().to_os_string(),
        std::ffi::OsString::from("-days"),
        std::ffi::OsString::from("365"),
        std::ffi::OsString::from("-subj"),
        std::ffi::OsString::from("/CN=localhost"),
        std::ffi::OsString::from("-addext"),
        std::ffi::OsString::from("subjectAltName=DNS:localhost,IP:127.0.0.1"),
    ];
    let output = bounded_exec::run(bounded_exec::RunRequest {
        command: bounded_exec::CommandSpec {
            program: openssl_exe.to_path_buf(),
            args,
            current_dir: out_abs.to_path_buf(),
            environment_mode: bounded_exec::EnvironmentMode::Clear,
            environment: Vec::new(),
            input: bounded_exec::Input::Null,
        },
        limits: bounded_exec::ExecutionLimits {
            timeout_ms: OPENSSL_TIMEOUT_MS,
            stdin_max_bytes: OPENSSL_STDIN_BYTES,
            stdout_max_bytes: OPENSSL_STDOUT_BYTES,
            stderr_max_bytes: OPENSSL_STDERR_BYTES,
            poll_interval_ms: OPENSSL_POLL_MS,
            teardown_timeout_ms: OPENSSL_TEARDOWN_MS,
        },
        termination_scope: bounded_exec::TerminationScope::ProcessGroup,
        outcome_policy: bounded_exec::OutcomePolicy::new(vec![0], true, true)
            .map_err(|error| format!("TLS generator policy error: {error:?}"))?,
    })
    .map_err(|error| format!("TLS generator execution failed: {error}"))?;

    match output.disposition {
        bounded_exec::Disposition::Succeeded => {
            std::fs::set_permissions(key_path, std::fs::Permissions::from_mode(0o600))
                .map_err(|error| format!("failed to protect key.pem permissions: {error}"))?;
            std::fs::set_permissions(cert_path, std::fs::Permissions::from_mode(0o644))
                .map_err(|error| format!("failed to set cert.pem permissions: {error}"))?;
            Ok(())
        }
        bounded_exec::Disposition::ExitFailed => {
            let stderr = String::from_utf8_lossy(&output.stderr.bytes);
            Err(format!("openssl TLS generation failed: {stderr}"))
        }
        bounded_exec::Disposition::TimedOut => Err("openssl TLS generation timed out".to_owned()),
        bounded_exec::Disposition::Cancelled => Err("openssl TLS generation cancelled".to_owned()),
        bounded_exec::Disposition::OutputLimitExceeded(_) => {
            Err("openssl TLS generation output exceeded bound".to_owned())
        }
    }
}
