use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;

mod authcheck;
mod bind;
mod probes;
mod qualify;
mod repo;
mod types;

const MAX_FLAGS: usize = 64;
const MAX_HTTP_REQUESTS: usize = 4096;

pub fn run(args: &[String], path_env: Option<&str>) -> types::Result<bool> {
    let flags = parse_flags(args)?;
    let (programs, authority_config_blake3) = build_programs(&flags, path_env)?;
    let endpoint = std::net::TcpListener::bind("127.0.0.1:0")?;
    let endpoint_port = endpoint.local_addr()?.port();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_worker = stop.clone();
    let server_handle = std::thread::spawn(move || serve_http_400(&endpoint, &stop_worker));
    let outcome = run_corpora(&programs, endpoint_port);
    stop.store(true, std::sync::atomic::Ordering::Release);
    let _is_woken = std::net::TcpStream::connect(("127.0.0.1", endpoint_port)).is_ok();
    let _is_joined = server_handle.join().is_ok();
    let (receipts, is_passed) = outcome?;
    write_receipt(&programs, &authority_config_blake3, receipts)?;
    Ok(is_passed)
}

fn build_programs(
    flags: &std::collections::BTreeMap<String, String>,
    path_env: Option<&str>,
) -> types::Result<(types::Programs, String)> {
    let flag = |key: &str| -> types::Result<std::path::PathBuf> {
        Ok(std::path::PathBuf::from(
            flags.get(key).ok_or_else(|| format!("{key} is required"))?,
        ))
    };
    let scratch = flag("--scratch")?;
    std::fs::create_dir_all(&scratch)?;
    let scratch = std::fs::canonicalize(&scratch)?;
    std::fs::set_permissions(
        &scratch,
        std::fs::Permissions::from_mode(types::PRIVATE_DIRECTORY),
    )?;
    // Every toolchain entry the planned commands need, from the store only.
    let path = path_env
        .ok_or("PATH is unset")?
        .split(':')
        .filter(|entry| entry.starts_with("/nix/store/"))
        .collect::<Vec<_>>()
        .join(":");
    let authority_config = std::fs::canonicalize(flag("--authority-config")?)?;
    let authority_config_blake3 = types::projection_authority(&authority_config)?;
    let mut programs = types::Programs {
        lattice: flag("--lattice")?,
        dispatch: std::fs::canonicalize(flag("--dispatch")?)?,
        fixture: std::fs::canonicalize(flag("--fixture")?)?,
        authority_config,
        bwrap: std::fs::canonicalize(flag("--bwrap")?)?,
        socat: std::fs::canonicalize(flag("--socat")?)?,
        shell: std::fs::canonicalize(flag("--shell")?)?,
        nix: std::fs::canonicalize(flag("--nix")?)?,
        out: flag("--out")?,
        probe: std::path::PathBuf::new(),
        path: format!(
            "{}:{path}",
            flag("--nix")?.parent().ok_or("nix path")?.display()
        ),
        scratch,
    };
    programs.probe = install_probe(&programs)?;
    Ok((programs, authority_config_blake3))
}

fn run_corpora(
    programs: &types::Programs,
    endpoint_port: u16,
) -> types::Result<(Vec<types::CaseReceipt>, bool)> {
    let mut receipts = Vec::with_capacity(8);
    let mut is_passed = true;
    for (corpus_path, writable_of) in [
        (
            types::CARGO_CORPUS,
            cargo_writable as fn(&str) -> Vec<String>,
        ),
        (types::NIX_CORPUS, nix_writable as fn(&str) -> Vec<String>),
    ] {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir
            .parent()
            .and_then(std::path::Path::parent)
            .unwrap_or(manifest_dir);
        let corpus = repo::read_corpus(workspace_root.join(corpus_path))?;
        for case in corpus.cases.iter().filter(|case| {
            matches!(
                case.id.as_str(),
                "alpha-tests" | "beta-tests" | "nix-alpha" | "nix-beta"
            )
        }) {
            let receipt = qualify::run_case(
                programs,
                &corpus,
                case,
                &writable_of(&case.id),
                endpoint_port,
            )?;
            is_passed &= case_passed(&case.id, &receipt);
            if receipts.len() < types::MAX_CASES {
                receipts.push(receipt);
            }
        }
    }
    Ok((receipts, is_passed))
}

fn case_passed(case_id: &str, receipt: &types::CaseReceipt) -> bool {
    receipt.probes_complete
        && types::command_qualified(
            case_id,
            receipt.command_exit,
            receipt.command_tail.as_deref(),
        )
        && receipt
            .refused_dispatches
            .iter()
            .all(types::refusal_qualified)
        && receipt
            .dispatch
            .get("exit")
            .and_then(serde_json::Value::as_i64)
            .is_some()
        && receipt
            .host_checks
            .iter()
            .all(|check| check.get("ok").and_then(serde_json::Value::as_bool) == Some(true))
        && receipt
            .source_authority_checks
            .iter()
            .all(|check| check.get("ok").and_then(serde_json::Value::as_bool) == Some(true))
}

fn write_receipt(
    programs: &types::Programs,
    authority_config_blake3: &str,
    receipts: Vec<types::CaseReceipt>,
) -> types::Result {
    let receipt = serde_json::json!({
        "schema": types::RECEIPT_SCHEMA,
        "lattice": programs.lattice,
        "lattice_blake3": repo::blake3_file(&programs.lattice)?,
        "authority_config": programs.authority_config,
        "authority_config_blake3": authority_config_blake3,
        "probe": programs.probe,
        "bwrap": programs.bwrap,
        "cases": receipts,
        "non_claims": [
            "no model was contacted; the worker is a probe in place of OMP",
            "confinement is Lattice's bubblewrap provider on this host only",
            "source authority was verified per operation via Basalt kiln://source/v1/ UCAN grants for materialization, writeback sealing and result retrieval",
            "no source reference was moved or published"
        ],
    });
    let mut bytes = serde_json::to_vec_pretty(&receipt)?;
    bytes.push(b'\n');
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&programs.out)?
        .write_all(&bytes)?;
    Ok(())
}

fn cargo_writable(case: &str) -> Vec<String> {
    let project = if case.starts_with("alpha") {
        "alpha"
    } else {
        "beta"
    };
    vec![format!("projects/{project}/src"), "shared/proto/src".into()]
}

fn nix_writable(_case: &str) -> Vec<String> {
    vec!["shared/proto".into()]
}

fn parse_flags(args: &[String]) -> types::Result<std::collections::BTreeMap<String, String>> {
    if args.len() > MAX_FLAGS.saturating_mul(2) {
        return Err("too many command-line flags".into());
    }
    let mut flags = std::collections::BTreeMap::new();
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            let missing = pair.first().map_or("", String::as_str);
            return Err(format!("{missing} requires a value").into());
        };
        if flags.len() < MAX_FLAGS {
            flags.insert(flag.clone(), value.clone());
        }
    }
    Ok(flags)
}

/// Place the probe in the Nix store, where the sandbox can execute it.
fn install_probe(programs: &types::Programs) -> types::Result<std::path::PathBuf> {
    let directory = programs.scratch.join("kiln-projected-runtime-probe");
    std::fs::create_dir_all(&directory)?;
    let script = directory.join("probe");
    std::fs::write(
        &script,
        types::PROBE.replace("@SHELL@", &programs.shell.to_string_lossy()),
    )?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    let output = std::process::Command::new(&programs.nix)
        .args([
            "--extra-experimental-features",
            "nix-command",
            "store",
            "add-path",
        ])
        .arg(&directory)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "nix store add-path failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(std::path::PathBuf::from(String::from_utf8(output.stdout)?.trim()).join("probe"))
}

fn serve_http_400(listener: &std::net::TcpListener, stop: &std::sync::atomic::AtomicBool) {
    for stream in listener.incoming().take(MAX_HTTP_REQUESTS).flatten() {
        if stop.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        let mut stream = stream;
        let mut buffer = [0u8; 4096];
        let _is_read = stream.read(&mut buffer).is_ok();
        let body = br#"{"error":{"message":"kiln-projected-runtime-400"}}"#;
        let _is_header_written = write!(
            stream,
            "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        )
        .is_ok();
        let _is_body_written = stream.write_all(body).is_ok();
    }
}
