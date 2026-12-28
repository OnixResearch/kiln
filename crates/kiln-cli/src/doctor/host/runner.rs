//! Imperative shell executing the SSH/local host probe and fetching `/v1/claims`.

use std::io::Write;
use std::process::{Command, Stdio};

use super::cli_and_probe::{build_ssh_probe_script, resolve_claims_url};
use super::eval_claims::short_hostname;
use super::eval_system::evaluate_probe_output;
use super::render::{exit_code_for_host, render_host_report_json, render_host_report_text};
use super::types::{
    CLAIMS_HTTP_TIMEOUT_SECS, HostArgs, SECTION_END, SECTION_HEADER, SSH_CONNECT_TIMEOUT_SECS,
};
use crate::doctor::{EXIT_FAILURE, read_local_hostname};

// ---------------------------------------------------------------------------
// Imperative shell
// ---------------------------------------------------------------------------

fn non_empty_trimmed(raw: Option<String>) -> Option<String> {
    raw.and_then(|value| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

pub(super) fn resolve_host_claims_url_with<F, R>(
    cli_override: Option<&str>,
    get_env: F,
    read_file: R,
) -> String
where
    F: Fn(&str) -> Option<String>,
    R: Fn(&std::path::Path) -> Option<String>,
{
    let cli_clean = cli_override.map(str::trim).filter(|v| !v.is_empty());
    let env_claims = non_empty_trimmed(get_env("KILN_CLAIMS_URL"));
    let env_kiln_url = non_empty_trimmed(get_env("KILN_URL"));
    let env_fleet_server = non_empty_trimmed(get_env("KILN_FLEET_SERVER"));
    let env_fleet_url = non_empty_trimmed(get_env("KILN_FLEET_URL"));
    if cli_clean.is_some()
        || env_claims.is_some()
        || env_kiln_url.is_some()
        || env_fleet_server.is_some()
        || env_fleet_url.is_some()
    {
        resolve_claims_url(
            cli_clean,
            env_claims.as_deref().or(env_kiln_url.as_deref()),
            env_fleet_server.as_deref(),
            env_fleet_url.as_deref(),
        )
    } else {
        onix_kiln_cli::ops_tools::common::resolve_kiln_claims_url_with(None, get_env, read_file)
    }
}

pub(crate) fn run_host(args: &HostArgs) -> i32 {
    let claims_url = resolve_host_claims_url_with(
        args.claims_url.as_deref(),
        |key| std::env::var(key).ok(),
        |path| {
            onix_kiln_cli::ops_tools::common::read_bounded_regular_config(
                path,
                onix_kiln_cli::ops_tools::common::MAX_COORDINATOR_CONFIG_BYTES,
            )
        },
    );

    let script = build_ssh_probe_script(args.user.as_deref());
    let probe_stdout = match execute_probe(&args.host, &script) {
        Ok(stdout) => stdout,
        Err(err) => {
            eprintln!("kiln doctor host {}: {err}", args.host);
            return EXIT_FAILURE;
        }
    };

    let claims_fetch = fetch_claims_json(&claims_url);
    let claims_ref = match &claims_fetch {
        Ok(body) => Ok(body.as_str()),
        Err(err) => Err(err.as_str()),
    };

    let report = match evaluate_probe_output(&args.host, &probe_stdout, &claims_url, claims_ref) {
        Ok(report) => report,
        Err(err) => {
            eprintln!("kiln doctor host {}: {err}", args.host);
            return EXIT_FAILURE;
        }
    };

    let rendered = if args.is_json {
        match render_host_report_json(&report) {
            Ok(json) => json,
            Err(err) => {
                eprintln!("kiln doctor host: {err}");
                return EXIT_FAILURE;
            }
        }
    } else {
        render_host_report_text(&report)
    };
    println!("{rendered}");
    exit_code_for_host(&report)
}

fn is_local_target(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1" {
        return true;
    }
    if host.contains('@') {
        return false;
    }
    if let Some(local) = read_local_hostname()
        && short_hostname(&local).eq_ignore_ascii_case(short_hostname(host))
    {
        return true;
    }
    false
}

fn execute_probe(host: &str, script: &str) -> Result<String, String> {
    let mut cmd = if is_local_target(host) {
        let mut local_cmd = Command::new("sh");
        local_cmd.arg("-s");
        local_cmd
    } else {
        let mut ssh_cmd = Command::new("ssh");
        ssh_cmd
            .arg("-o")
            .arg("BatchMode=yes")
            .arg("-o")
            .arg(format!("ConnectTimeout={SSH_CONNECT_TIMEOUT_SECS}"))
            .arg("-o")
            .arg("ServerAliveInterval=5")
            .arg("-o")
            .arg("ServerAliveCountMax=2")
            .arg("--")
            .arg(host)
            .arg("sh -s");
        ssh_cmd
    };

    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to spawn probe command: {err}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .map_err(|err| format!("failed to write probe script to stdin: {err}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|err| format!("failed waiting for probe output: {err}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if stdout.contains(SECTION_HEADER) && stdout.contains(SECTION_END) {
        return Ok(stdout);
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let status_desc = output.status.code().map_or_else(
        || "terminated by signal".to_owned(),
        |c| format!("exit {c}"),
    );
    if stderr.is_empty() {
        Err(format!(
            "probe failed ({status_desc}) with incomplete output"
        ))
    } else {
        Err(format!("probe failed ({status_desc}): {stderr}"))
    }
}

fn fetch_claims_json(url: &str) -> Result<String, String> {
    let client = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(CLAIMS_HTTP_TIMEOUT_SECS))
        .timeout_read(std::time::Duration::from_secs(CLAIMS_HTTP_TIMEOUT_SECS))
        .build();
    match client.get(url).call() {
        Ok(resp) => resp
            .into_string()
            .map_err(|err| format!("failed to read response body: {err}")),
        Err(err) => Err(err.to_string()),
    }
}
