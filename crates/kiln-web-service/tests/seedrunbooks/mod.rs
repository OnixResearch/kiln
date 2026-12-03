pub mod cases;
pub mod catalog;
pub mod extra;
pub mod port;
pub mod setup;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub const CA_PEM: &[u8] = include_bytes!(concat!(
    env!("KILN_WORKSPACE_ROOT"),
    "/fixtures/http-observation/tls/ca-cert.pem"
));
pub const CERT_PEM: &[u8] = include_bytes!(concat!(
    env!("KILN_WORKSPACE_ROOT"),
    "/fixtures/http-observation/tls/cert.pem"
));
pub const KEY_PEM: &[u8] = include_bytes!(concat!(
    env!("KILN_WORKSPACE_ROOT"),
    "/fixtures/http-observation/tls/key.pem"
));

pub fn repo_root() -> TestResult<std::path::PathBuf> {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(std::path::Path::parent)
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| "workspace root missing".into())
}

pub fn catalog_dir() -> TestResult<std::path::PathBuf> {
    Ok(repo_root()?.join("runbooks"))
}

pub fn json_body(resp: &kiln_web_service::engine::ApiResponse) -> TestResult<serde_json::Value> {
    Ok(serde_json::from_slice(&resp.body)?)
}

pub fn ptr<'a>(val: &'a serde_json::Value, path: &str) -> TestResult<&'a serde_json::Value> {
    val.pointer(path)
        .ok_or_else(|| format!("missing JSON pointer {path} in {val}").into())
}

pub fn ptr_str(val: &serde_json::Value, path: &str) -> TestResult<String> {
    ptr(val, path)?
        .as_str()
        .map(std::borrow::ToOwned::to_owned)
        .ok_or_else(|| format!("JSON pointer {path} is not a string").into())
}

pub fn principal(
    id: &str,
    role: kiln_web_service::engine::Role,
) -> kiln_web_service::access::Principal {
    kiln_web_service::access::Principal {
        id: id.to_owned(),
        label: id.to_owned(),
        role,
        agent: None,
    }
}

pub fn post(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    body: serde_json::Value,
    actor: &kiln_web_service::access::Principal,
) -> TestResult<kiln_web_service::engine::ApiResponse> {
    let bytes = serde_json::to_vec(&body)?;
    engine
        .api_as("POST", path, &bytes, actor)
        .map_err(|err| format!("POST {path}: {err}").into())
}

pub fn get_with_work(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    actor: &kiln_web_service::access::Principal,
    work: &kiln_web_service::rollups::ImplementationWorkIndex,
) -> TestResult<kiln_web_service::engine::ApiResponse> {
    engine
        .api_as_with_work("GET", path, b"", actor, work)
        .map_err(|err| format!("GET {path}: {err}").into())
}

pub fn find_exe(name: &str) -> TestResult<std::path::PathBuf> {
    let output = std::process::Command::new("sh")
        .args(["-c", "command -v \"$1\"", "sh", name])
        .output()?;
    if !output.status.success() {
        return Err(format!("required executable missing from PATH: {name}").into());
    }
    let resolved = String::from_utf8(output.stdout)?;
    let trimmed = resolved.trim();
    if trimmed.is_empty() {
        return Err(format!("empty path resolved for {name}").into());
    }
    Ok(std::path::PathBuf::from(trimmed))
}

/// Build a hermetic `python3` command for running a seed-runbook asset script
/// inside `work_dir` with an isolated per-test `CARGO_TARGET_DIR` and
/// `CARGO_INCREMENTAL=0`, so child Cargo commands never inherit or contend on
/// the host's global `CARGO_TARGET_DIR` while preserving `RUSTC_WRAPPER`.
pub fn hermetic_asset_script_command(
    python3: &std::ffi::OsStr,
    script: &std::path::Path,
    work_dir: &std::path::Path,
    cargo_target_dir: &std::path::Path,
) -> std::process::Command {
    let mut cmd = std::process::Command::new(python3);
    cmd.arg(script)
        .env("KILN_WORK_DIR", work_dir)
        .env("CARGO_TARGET_DIR", cargo_target_dir)
        .env("CARGO_INCREMENTAL", "0");
    cmd
}
