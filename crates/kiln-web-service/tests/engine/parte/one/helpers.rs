use std::os::unix::fs::PermissionsExt;

pub const CERTIFICATE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/cert.pem"
));
pub const KEY: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/key.pem"
));
pub const CA: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/ca-cert.pem"
));

const MAX_SNAPSHOT_ENTRIES: usize = 4096;

pub struct Service(pub std::process::Child);

impl Drop for Service {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) && self.0.kill().is_ok() {
            let _is_reaped = self.0.wait().is_ok();
        }
    }
}

pub fn set_secret_permissions(
    profile: &kiln_web_service::profile::ServiceProfile,
    mode: u32,
) -> crate::support::TestResult {
    for path in [
        std::path::Path::new(&profile.tls.private_key_path),
        &profile.operator_token_file,
        &profile.worker_token_file,
    ] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(crate::support::err)?;
    }
    Ok(())
}

pub fn runtime_fixture() -> crate::support::TestResult<(
    tempfile::TempDir,
    kiln_web_service::profile::ServiceProfile,
    std::path::PathBuf,
)> {
    let (root, mut profile, _) = crate::support::env::fixture()?;
    // Reserve an otherwise free port only for the fixture, not during preflight.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(crate::support::err)?;
    profile.listen_address = listener.local_addr().map_err(crate::support::err)?;
    profile.origin = format!("https://localhost:{}", profile.listen_address.port());
    drop(listener);
    std::fs::write(&profile.tls.certificate_path, CERTIFICATE).map_err(crate::support::err)?;
    std::fs::write(&profile.tls.private_key_path, KEY).map_err(crate::support::err)?;
    std::fs::write(&profile.operator_token_file, [b'a'; 64]).map_err(crate::support::err)?;
    std::fs::write(&profile.worker_token_file, [b'b'; 64]).map_err(crate::support::err)?;
    set_secret_permissions(&profile, 0o400)?;
    let path = root.path().join("service.json");
    let encoded = serde_json::to_vec(&profile).map_err(crate::support::err)?;
    std::fs::write(&path, encoded).map_err(crate::support::err)?;
    Ok((root, profile, path))
}

fn collect_dir_entries(
    dir: &std::path::Path,
    remaining: usize,
    result: &mut std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>,
) -> crate::support::TestResult<Vec<std::path::PathBuf>> {
    let mut subdirs = Vec::with_capacity(8);
    for entry in std::fs::read_dir(dir).map_err(crate::support::err)? {
        if result.len() + remaining + subdirs.len() >= MAX_SNAPSHOT_ENTRIES {
            return Err("snapshot exceeded entry limit".to_owned());
        }
        let entry = entry.map_err(crate::support::err)?;
        let entry_path = entry.path();
        let file_type = entry.file_type().map_err(crate::support::err)?;
        if file_type.is_dir() {
            subdirs.push(entry_path);
        } else {
            let bytes = std::fs::read(&entry_path).map_err(crate::support::err)?;
            result.insert(entry_path, bytes);
        }
    }
    Ok(subdirs)
}

pub fn snapshot(
    path: &std::path::Path,
) -> crate::support::TestResult<std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>> {
    let mut result = std::collections::BTreeMap::new();
    if !path.exists() {
        return Ok(result);
    }
    let mut stack = Vec::with_capacity(64);
    stack.push(path.to_path_buf());
    while let Some(dir) = stack.pop() {
        if result.len() >= MAX_SNAPSHOT_ENTRIES {
            return Err("snapshot exceeded entry limit".to_owned());
        }
        result.insert(dir.clone(), Vec::new());
        let subdirs = collect_dir_entries(&dir, stack.len(), &mut result)?;
        stack.extend(subdirs);
    }
    Ok(result)
}

pub fn https_client(timeout_secs: u64) -> crate::support::TestResult<reqwest::blocking::Client> {
    let cert = reqwest::Certificate::from_pem(CA).map_err(crate::support::err)?;
    reqwest::blocking::Client::builder()
        .add_root_certificate(cert)
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .build()
        .map_err(crate::support::err)
}

pub fn await_ready(receiver: &std::os::unix::net::UnixDatagram) -> crate::support::TestResult {
    let mut notification = [0_u8; 32];
    let count = receiver
        .recv(&mut notification)
        .map_err(crate::support::err)?;
    assert_eq!(notification.get(..count), Some(b"READY=1".as_slice()));
    Ok(())
}

pub fn header_str<'a>(response: &'a reqwest::blocking::Response, name: &str) -> Option<&'a str> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
}
