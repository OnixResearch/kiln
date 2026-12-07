use kiln_onixos_pilot::{
    AtomicSwapReport, BundleSwapState, MAX_CONFIG_BYTES, MantleServiceBundle, OperatorRequest,
    PilotProfile, Result, SignedRequest, apply_atomic_bundle_swap, identity, keygen, load_json,
    now_unix, prepare_request, publish_new, reconcile, replay, sign, start,
};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

const HEALTH_PROBE_TIMEOUT_SECS: u64 = 5;
const MAX_HTTP_STATUS_LINE_BYTES: usize = 1024;
const EXIT_HEALTHY: i32 = 0;
const EXIT_REJECTED_OR_ROLLED_BACK: i32 = 1;

const USAGE: &str = "kiln-onixos-pilot commands:
  keygen SECRET_JSON PUBLIC_JSON
  runtime-profile ASPEN_DOCUMENT_JSON
  native-workflow RADICLE_PROFILE_JSON TRIGGER_JSON [EFFECT_ID]
  profile-identity PROFILE_JSON
  prepare-request PROFILE_JSON TRIGGER_JSON ISSUED_UNIX EXPIRES_UNIX REQUEST_JSON
  sign SECRET_JSON REQUEST_JSON SIGNED_JSON
  start PROFILE_JSON SIGNED_JSON JOURNAL_JSON
  reconcile PROFILE_JSON JOURNAL_JSON [WORKER_RESULT_JSON]
  replay PROFILE_JSON JOURNAL_JSON
  serve PROFILE_JSON JOURNAL_JSON HTTP_PROFILE_JSON
  ucan-init HTTP_TEMPLATE_JSON PROFILE_JSON JOURNAL_JSON PRIVATE_DIRECTORY
  ucan-probe PROFILE_JSON JOURNAL_JSON PRIVATE_DIRECTORY
  swap-bundle --bundle-json <path> --active-link <path> [--staged-binary <path>] [--json]
  now
All files are bounded JSON. New files refuse replacement; the journal alone is atomically updated.
Operator/public keys are base64url raw Ed25519 bytes wrapped as JSON strings.
ucan-init creates PRIVATE_DIRECTORY/{credentials.json,http.json}; serve uses that http.json.
No command publishes remote status, releases worker roots, or stops an external service.";

fn profile(path: &str) -> Result<PilotProfile> {
    load_json(Path::new(path), MAX_CONFIG_BYTES)
}
fn emit<T: serde::Serialize>(value: &T) -> Result<()> {
    println!(
        "{}",
        serde_json::to_string_pretty(value).map_err(|error| error.to_string())?
    );
    Ok(())
}
fn native_workflow(config: &str, trigger: &str, effect_id: Option<&str>) -> Result<()> {
    let config: kiln_adapter_radicle::RadicleShellConfig =
        load_json(Path::new(config), MAX_CONFIG_BYTES)?;
    let admitted = kiln_adapter_radicle::admit_config(config)
        .map_err(|error| format!("Radicle config: {error:?}"))?;
    let mut record = kiln_adapter_radicle::plan_trigger(
        admitted.shell(),
        load_json(Path::new(trigger), MAX_CONFIG_BYTES)?,
    )
    .map_err(|error| format!("Radicle workflow plan: {error:?}"))?;
    if let Some(effect_id) = effect_id {
        record.plan.effect_id = kiln_types::EffectId::new(effect_id)
            .map_err(|error| format!("native callback effect: {error:?}"))?;
    }
    emit(
        &kiln_adapter_lattice::lower_request(admitted.lattice(), &record.plan)
            .map_err(|error| format!("native Lattice request: {error:?}"))?,
    )
}
fn run() -> Result<()> {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    match arguments
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["keygen", secret, public] => keygen(Path::new(secret), Path::new(public)),
        ["runtime-profile", input] => {
            let document: kiln_adapter_aspen::AspenRuntimeProfileDocument =
                load_json(Path::new(input), MAX_CONFIG_BYTES)?;
            emit(
                &document
                    .into_runtime_profile()
                    .map_err(|error| format!("runtime profile document: {error:?}"))?,
            )
        }
        ["native-workflow", config, trigger] => native_workflow(config, trigger, None),
        ["native-workflow", config, trigger, effect_id] => {
            native_workflow(config, trigger, Some(effect_id))
        }
        ["profile-identity", input] => {
            let profile = profile(input)?;
            profile.admit()?;
            emit(&identity(&profile)?)
        }
        ["prepare-request", input, trigger, issued, expires, output] => {
            let request = prepare_request(
                &profile(input)?,
                load_json(Path::new(trigger), MAX_CONFIG_BYTES)?,
                issued.parse::<u64>().map_err(|error| error.to_string())?,
                expires.parse::<u64>().map_err(|error| error.to_string())?,
            )?;
            publish_new(Path::new(output), &request)
        }
        ["sign", secret, request, output] => {
            let request: OperatorRequest = load_json(Path::new(request), MAX_CONFIG_BYTES)?;
            publish_new(Path::new(output), &sign(Path::new(secret), request)?)
        }
        ["start", input, signed, journal] => {
            let profile = profile(input)?;
            let signed: SignedRequest = load_json(Path::new(signed), profile.max_request_bytes)?;
            emit(&start(&profile, signed, Path::new(journal))?)
        }
        ["reconcile", input, journal] => {
            emit(&reconcile(&profile(input)?, Path::new(journal), None)?)
        }
        ["reconcile", input, journal, worker] => emit(&reconcile(
            &profile(input)?,
            Path::new(journal),
            Some(Path::new(worker)),
        )?),
        ["replay", input, journal] => emit(&replay(&profile(input)?, Path::new(journal))?),
        ["serve", input, journal, http] => kiln_onixos_pilot::observation::serve(
            &profile(input)?,
            Path::new(journal),
            load_json(Path::new(http), MAX_CONFIG_BYTES)?,
        ),
        ["ucan-init", template, input, journal, directory] => kiln_onixos_pilot::probe::init(
            Path::new(template),
            &profile(input)?,
            Path::new(journal),
            Path::new(directory),
        ),
        ["ucan-probe", input, journal, directory] => emit(&kiln_onixos_pilot::probe::run(
            &profile(input)?,
            Path::new(journal),
            Path::new(directory),
        )?),
        ["swap-bundle", rest @ ..] => {
            let outcome = run_swap_bundle(rest, probe_bundle_health);
            if let Some(stdout) = outcome.stdout {
                println!("{stdout}");
            }
            if let Some(stderr) = outcome.stderr {
                eprintln!("{stderr}");
            }
            if outcome.exit_code != EXIT_HEALTHY {
                std::process::exit(outcome.exit_code);
            }
            Ok(())
        }
        ["now"] => emit(&now_unix()?),
        ["help"] | ["--help"] | [] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SwapBundleArgs {
    bundle_json: PathBuf,
    active_link: PathBuf,
    staged_binary: Option<PathBuf>,
    is_json: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SwapBundleOutcome {
    exit_code: i32,
    stdout: Option<String>,
    stderr: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
struct SwapBundleErrorPayload {
    status: String,
    error: String,
}

fn validate_active_link_path(raw: &str) -> Result<PathBuf> {
    if raw.is_empty() {
        return Err("--active-link must not be empty".to_owned());
    }
    if !raw.starts_with('/') || raw == "/" {
        return Err(format!(
            "--active-link must be an absolute non-root path: {raw:?}"
        ));
    }
    if raw.starts_with("/nix/store/") || raw == "/nix/store" {
        return Err(format!(
            "--active-link must not target /nix/store/: {raw:?}"
        ));
    }
    if raw.contains('\0')
        || raw.contains("//")
        || raw
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(format!(
            "--active-link contains forbidden characters or double slashes: {raw:?}"
        ));
    }
    let path = PathBuf::from(raw);
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
    {
        return Err(format!(
            "--active-link must not contain path traversal segments: {raw:?}"
        ));
    }
    if path.parent().is_none() || path.file_name().is_none() {
        return Err(format!(
            "--active-link must have a parent directory and filename: {raw:?}"
        ));
    }
    Ok(path)
}

fn parse_swap_bundle_args(args: &[&str]) -> Result<SwapBundleArgs> {
    let mut bundle_json: Option<PathBuf> = None;
    let mut active_link: Option<PathBuf> = None;
    let mut staged_binary: Option<PathBuf> = None;
    let mut is_json = false;
    let mut idx = 0usize;

    while let Some(&flag) = args.get(idx) {
        match flag {
            "--bundle-json" => {
                let Some(&value) = args.get(idx.saturating_add(1)) else {
                    return Err("--bundle-json requires a file path".to_owned());
                };
                if value.is_empty() {
                    return Err("--bundle-json path must not be empty".to_owned());
                }
                bundle_json = Some(PathBuf::from(value));
                idx = idx.saturating_add(2);
            }
            "--active-link" => {
                let Some(&value) = args.get(idx.saturating_add(1)) else {
                    return Err("--active-link requires an absolute symlink path".to_owned());
                };
                active_link = Some(validate_active_link_path(value)?);
                idx = idx.saturating_add(2);
            }
            "--staged-binary" => {
                let Some(&value) = args.get(idx.saturating_add(1)) else {
                    return Err("--staged-binary requires a file path".to_owned());
                };
                if value.is_empty() {
                    return Err("--staged-binary path must not be empty".to_owned());
                }
                staged_binary = Some(PathBuf::from(value));
                idx = idx.saturating_add(2);
            }
            "--json" => {
                is_json = true;
                idx = idx.saturating_add(1);
            }
            other => {
                return Err(format!("unknown swap-bundle argument: {other:?}"));
            }
        }
    }

    let Some(bundle_json) = bundle_json else {
        return Err("missing required --bundle-json <path>".to_owned());
    };
    let Some(active_link) = active_link else {
        return Err("missing required --active-link <path>".to_owned());
    };

    Ok(SwapBundleArgs {
        bundle_json,
        active_link,
        staged_binary,
        is_json,
    })
}

fn render_swap_error(error: String, is_json: bool) -> SwapBundleOutcome {
    if is_json {
        let payload = SwapBundleErrorPayload {
            status: "rejected".to_owned(),
            error: error.clone(),
        };
        match serde_json::to_string_pretty(&payload) {
            Ok(rendered) => SwapBundleOutcome {
                exit_code: EXIT_REJECTED_OR_ROLLED_BACK,
                stdout: Some(rendered),
                stderr: None,
            },
            Err(serde_err) => SwapBundleOutcome {
                exit_code: EXIT_REJECTED_OR_ROLLED_BACK,
                stdout: None,
                stderr: Some(format!(
                    "kiln.onixos_pilot.swap_bundle.failure: {error} (json error: {serde_err})"
                )),
            },
        }
    } else {
        SwapBundleOutcome {
            exit_code: EXIT_REJECTED_OR_ROLLED_BACK,
            stdout: None,
            stderr: Some(format!("kiln.onixos_pilot.swap_bundle.failure: {error}")),
        }
    }
}

fn render_swap_report(report: &AtomicSwapReport, is_json: bool) -> SwapBundleOutcome {
    let healthy = report.final_state == BundleSwapState::Healthy && !report.rolled_back;
    let exit_code = if healthy {
        EXIT_HEALTHY
    } else {
        EXIT_REJECTED_OR_ROLLED_BACK
    };

    if is_json {
        match serde_json::to_string_pretty(report) {
            Ok(rendered) => SwapBundleOutcome {
                exit_code,
                stdout: Some(rendered),
                stderr: None,
            },
            Err(serde_err) => SwapBundleOutcome {
                exit_code: EXIT_REJECTED_OR_ROLLED_BACK,
                stdout: None,
                stderr: Some(format!("failed to serialize AtomicSwapReport: {serde_err}")),
            },
        }
    } else if healthy {
        SwapBundleOutcome {
            exit_code,
            stdout: Some(format!(
                "OK: swapped active link to {} (state=Healthy)",
                report
                    .active_target
                    .as_ref()
                    .map_or_else(|| "none".to_owned(), |p| p.display().to_string())
            )),
            stderr: None,
        }
    } else {
        SwapBundleOutcome {
            exit_code,
            stdout: None,
            stderr: Some(format!(
                "FAIL: bundle swap rolled back (reason={})",
                report.rollback_reason.as_deref().unwrap_or("unknown")
            )),
        }
    }
}

fn run_swap_bundle<F>(raw_args: &[&str], health_probe: F) -> SwapBundleOutcome
where
    F: FnOnce(&MantleServiceBundle, &Path) -> Result<()>,
{
    let want_json = raw_args.contains(&"--json");
    let parsed = match parse_swap_bundle_args(raw_args) {
        Ok(args) => args,
        Err(error) => return render_swap_error(error, want_json),
    };

    let bundle: MantleServiceBundle = match load_json(&parsed.bundle_json, MAX_CONFIG_BYTES) {
        Ok(bundle) => bundle,
        Err(error) => return render_swap_error(format!("invalid bundle JSON: {error}"), parsed.is_json),
    };

    let staged_binary = parsed
        .staged_binary
        .as_deref()
        .unwrap_or_else(|| Path::new(&bundle.mantle_store_path));

    match apply_atomic_bundle_swap(&bundle, staged_binary, &parsed.active_link, health_probe) {
        Ok(report) => render_swap_report(&report, parsed.is_json),
        Err(error) => render_swap_error(error.to_string(), parsed.is_json),
    }
}

fn probe_bundle_health(bundle: &MantleServiceBundle, active_link: &Path) -> Result<()> {
    let _target = std::fs::read_link(active_link)
        .map_err(|error| format!("active link unreadable after swap: {error}"))?;
    let url = bundle.health_probe_url.as_str();
    let timeout = Duration::from_secs(HEALTH_PROBE_TIMEOUT_SECS);

    if let Some(socket_path) = url.strip_prefix("unix://") {
        let _stream = UnixStream::connect(socket_path)
            .map_err(|error| format!("unix health socket {socket_path} failed: {error}"))?;
        return Ok(());
    }

    if let Some(rest) = url.strip_prefix("http://") {
        let (host_port, req_path) = match rest.find('/') {
            Some(slash_idx) => (
                rest.get(..slash_idx).unwrap_or(rest),
                rest.get(slash_idx..).unwrap_or("/"),
            ),
            None => (rest, "/"),
        };
        let addr_spec = if host_port.contains(':') {
            host_port.to_owned()
        } else {
            format!("{host_port}:80")
        };
        let mut addrs = addr_spec
            .to_socket_addrs()
            .map_err(|error| format!("failed to resolve {addr_spec}: {error}"))?;
        let Some(addr) = addrs.next() else {
            return Err(format!("no socket address resolved for {addr_spec}"));
        };
        let mut stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|error| format!("health probe connect failed for {url}: {error}"))?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let request = format!(
            "GET {req_path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| format!("health probe write failed for {url}: {error}"))?;

        let mut buf = [0u8; MAX_HTTP_STATUS_LINE_BYTES];
        let count = stream
            .read(&mut buf)
            .map_err(|error| format!("health probe read failed for {url}: {error}"))?;
        let raw_head = String::from_utf8_lossy(buf.get(..count).unwrap_or(&[]));
        let status_line = raw_head.lines().next().unwrap_or("");
        let is_2xx = status_line
            .split_whitespace()
            .nth(1)
            .is_some_and(|code| code.len() == 3 && code.starts_with('2'));
        if is_2xx {
            return Ok(());
        }
        return Err(format!(
            "health probe {url} returned non-2xx status: {status_line:?}"
        ));
    }

    if let Some(rest) = url.strip_prefix("https://") {
        let host_port = match rest.find('/') {
            Some(slash_idx) => rest.get(..slash_idx).unwrap_or(rest),
            None => rest,
        };
        let addr_spec = if host_port.contains(':') {
            host_port.to_owned()
        } else {
            format!("{host_port}:443")
        };
        let mut addrs = addr_spec
            .to_socket_addrs()
            .map_err(|error| format!("failed to resolve {addr_spec}: {error}"))?;
        let Some(addr) = addrs.next() else {
            return Err(format!("no socket address resolved for {addr_spec}"));
        };
        let _stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|error| format!("HTTPS health probe connect failed for {url}: {error}"))?;
        return Ok(());
    }

    Err(format!("unsupported health_probe_url scheme: {url:?}"))
}

fn main() {
    if let Err(error) = run() {
        eprintln!("kiln.onixos_pilot.failure: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_onixos_pilot::SERVICE_BUNDLE_SCHEMA;
    use std::fs::{self, File};
    use std::net::TcpListener;
    use std::os::unix::fs as unix_fs;
    use tempfile::TempDir;

    fn sample_nar_sha256() -> String {
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned()
    }

    fn write_bytes(dir: &Path, name: &str, bytes: &[u8]) -> Result<(PathBuf, String)> {
        let path = dir.join(name);
        let mut file = File::create(&path).map_err(|err| err.to_string())?;
        file.write_all(bytes).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
        let digest = blake3::hash(bytes).to_hex().to_string();
        Ok((path, digest))
    }

    fn write_bundle_json(
        dir: &Path,
        name: &str,
        binary_blake3: String,
        health_probe_url: String,
    ) -> Result<PathBuf> {
        let bundle = MantleServiceBundle {
            schema: SERVICE_BUNDLE_SCHEMA.to_owned(),
            service_name: "kiln-control-plane".to_owned(),
            binary_blake3,
            nar_sha256: sample_nar_sha256(),
            mantle_store_path: "/mantle/store/abc123-kiln-control-plane/bin/kiln".to_owned(),
            claim_fence: Some(4135),
            required_capabilities: vec!["net.bind".to_owned()],
            health_probe_url,
            rollback_generation: 9,
        };
        let path = dir.join(name);
        let raw = serde_json::to_string_pretty(&bundle).map_err(|err| err.to_string())?;
        fs::write(&path, raw).map_err(|err| err.to_string())?;
        Ok(path)
    }

    fn spawn_http_probe_server(
        status_line: &'static str,
    ) -> Result<(String, std::thread::JoinHandle<()>)> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
        let addr = listener.local_addr().map_err(|err| err.to_string())?;
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 512];
                let _ = stream.read(&mut req_buf);
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        Ok((format!("http://{addr}/healthz"), handle))
    }

    #[test]
    fn parse_swap_bundle_args_validates_flags_and_rejects_bad_paths() {
        let ok = parse_swap_bundle_args(&[
            "--bundle-json",
            "/tmp/bundle.json",
            "--active-link",
            "/run/kiln/active-service",
            "--json",
        ]);
        assert_eq!(
            ok,
            Ok(SwapBundleArgs {
                bundle_json: PathBuf::from("/tmp/bundle.json"),
                active_link: PathBuf::from("/run/kiln/active-service"),
                staged_binary: None,
                is_json: true,
            })
        );

        assert!(parse_swap_bundle_args(&[]).is_err());
        assert!(parse_swap_bundle_args(&["--bundle-json", "/tmp/b.json"]).is_err());
        assert!(
            parse_swap_bundle_args(&[
                "--bundle-json",
                "/tmp/b.json",
                "--active-link",
                "relative/link",
            ])
            .is_err()
        );
        assert!(
            parse_swap_bundle_args(&[
                "--bundle-json",
                "/tmp/b.json",
                "--active-link",
                "/run/kiln/../escape",
            ])
            .is_err()
        );
        assert!(
            parse_swap_bundle_args(&[
                "--bundle-json",
                "/tmp/b.json",
                "--active-link",
                "/nix/store/aaaa-svc",
            ])
            .is_err()
        );
        assert!(
            parse_swap_bundle_args(&[
                "--bundle-json",
                "/tmp/b.json",
                "--active-link",
                "/run/kiln/active",
                "--unknown",
            ])
            .is_err()
        );
    }

    #[test]
    fn swap_bundle_cli_promotes_healthy_bundle_with_exit_0() -> Result<()> {
        let dir = TempDir::new().map_err(|err| err.to_string())?;
        let (old_bin, _) = write_bytes(dir.path(), "kiln-v1", b"old-bin-v1")?;
        let (new_bin, new_digest) = write_bytes(dir.path(), "kiln-v2", b"new-bin-v2")?;
        let active_link = dir.path().join("active-service");
        unix_fs::symlink(&old_bin, &active_link).map_err(|err| err.to_string())?;

        let (probe_url, server_handle) = spawn_http_probe_server("200 OK")?;
        let bundle_json = write_bundle_json(dir.path(), "bundle.json", new_digest, probe_url)?;

        let bundle_str = bundle_json.to_string_lossy().into_owned();
        let link_str = active_link.to_string_lossy().into_owned();
        let bin_str = new_bin.to_string_lossy().into_owned();

        let outcome = run_swap_bundle(
            &[
                "--bundle-json",
                &bundle_str,
                "--active-link",
                &link_str,
                "--staged-binary",
                &bin_str,
                "--json",
            ],
            probe_bundle_health,
        );
        let _ = server_handle.join();

        assert_eq!(outcome.exit_code, EXIT_HEALTHY);
        assert!(outcome.stderr.is_none());
        let report: AtomicSwapReport = serde_json::from_str(
            outcome.stdout.as_deref().unwrap_or(""),
        )
        .map_err(|err| err.to_string())?;
        assert_eq!(report.final_state, BundleSwapState::Healthy);
        assert!(!report.rolled_back);
        assert_eq!(report.previous_target, Some(old_bin));
        assert_eq!(report.active_target, Some(new_bin.clone()));
        assert_eq!(
            fs::read_link(&active_link).map_err(|err| err.to_string())?,
            new_bin
        );
        Ok(())
    }

    #[test]
    fn swap_bundle_cli_rejects_tampered_binary_and_bad_json_with_exit_1() -> Result<()> {
        let dir = TempDir::new().map_err(|err| err.to_string())?;
        let (old_bin, _) = write_bytes(dir.path(), "kiln-v1", b"old-bin-v1")?;
        let (tampered_bin, _) = write_bytes(dir.path(), "kiln-v2-bad", b"tampered-bytes")?;
        let expected_digest = blake3::hash(b"expected-clean-bytes").to_hex().to_string();
        let active_link = dir.path().join("active-service");
        unix_fs::symlink(&old_bin, &active_link).map_err(|err| err.to_string())?;

        let bundle_json = write_bundle_json(
            dir.path(),
            "bundle.json",
            expected_digest,
            "http://127.0.0.1:9/healthz".to_owned(),
        )?;

        let bundle_str = bundle_json.to_string_lossy().into_owned();
        let link_str = active_link.to_string_lossy().into_owned();
        let bin_str = tampered_bin.to_string_lossy().into_owned();

        let outcome = run_swap_bundle(
            &[
                "--bundle-json",
                &bundle_str,
                "--active-link",
                &link_str,
                "--staged-binary",
                &bin_str,
                "--json",
            ],
            probe_bundle_health,
        );
        assert_eq!(outcome.exit_code, EXIT_REJECTED_OR_ROLLED_BACK);
        assert!(
            outcome
                .stdout
                .as_deref()
                .unwrap_or("")
                .contains("blake3 mismatch")
        );
        assert_eq!(
            fs::read_link(&active_link).map_err(|err| err.to_string())?,
            old_bin
        );

        // Strict JSON parsing rejects unknown fields.
        let bad_json_path = dir.path().join("bad-bundle.json");
        fs::write(&bad_json_path, r#"{"schema":"kiln.onixos-service-bundle.v1","unexpected":1}"#)
            .map_err(|err| err.to_string())?;
        let bad_json_str = bad_json_path.to_string_lossy().into_owned();
        let bad_outcome = run_swap_bundle(
            &[
                "--bundle-json",
                &bad_json_str,
                "--active-link",
                &link_str,
                "--json",
            ],
            probe_bundle_health,
        );
        assert_eq!(bad_outcome.exit_code, EXIT_REJECTED_OR_ROLLED_BACK);
        assert_eq!(
            fs::read_link(&active_link).map_err(|err| err.to_string())?,
            old_bin
        );
        Ok(())
    }

    #[test]
    fn swap_bundle_cli_rolls_back_on_failed_health_probe_with_exit_1() -> Result<()> {
        let dir = TempDir::new().map_err(|err| err.to_string())?;
        let (old_bin, _) = write_bytes(dir.path(), "kiln-v1", b"old-bin-v1")?;
        let (new_bin, new_digest) = write_bytes(dir.path(), "kiln-v2", b"new-bin-v2")?;
        let active_link = dir.path().join("active-service");
        unix_fs::symlink(&old_bin, &active_link).map_err(|err| err.to_string())?;

        let (probe_url, server_handle) = spawn_http_probe_server("503 Service Unavailable")?;
        let bundle_json = write_bundle_json(dir.path(), "bundle.json", new_digest, probe_url)?;

        let bundle_str = bundle_json.to_string_lossy().into_owned();
        let link_str = active_link.to_string_lossy().into_owned();
        let bin_str = new_bin.to_string_lossy().into_owned();

        let outcome = run_swap_bundle(
            &[
                "--bundle-json",
                &bundle_str,
                "--active-link",
                &link_str,
                "--staged-binary",
                &bin_str,
                "--json",
            ],
            probe_bundle_health,
        );
        let _ = server_handle.join();

        assert_eq!(outcome.exit_code, EXIT_REJECTED_OR_ROLLED_BACK);
        let report: AtomicSwapReport = serde_json::from_str(
            outcome.stdout.as_deref().unwrap_or(""),
        )
        .map_err(|err| err.to_string())?;
        assert_eq!(report.final_state, BundleSwapState::RolledBack);
        assert!(report.rolled_back);
        assert_eq!(report.previous_target, Some(old_bin.clone()));
        assert_eq!(report.active_target, Some(old_bin.clone()));
        assert_eq!(
            fs::read_link(&active_link).map_err(|err| err.to_string())?,
            old_bin
        );
        Ok(())
    }
}
