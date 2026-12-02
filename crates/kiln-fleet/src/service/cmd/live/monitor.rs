//! Interactive terminal watch loop and inline operator commands.

use std::io::BufRead as _;
use std::io::Write as _;

const WATCH_CHANNEL_CAPACITY: usize = 256;
const DEFAULT_WATCH_INTERVAL_SECS: u64 = 5;
const MAX_WATCH_INTERVAL_SECS: u64 = 3_600;
const MS_PER_SEC: u64 = 1_000;

#[derive(Debug)]
enum WaitOutcome {
    Refresh,
    Input(String),
    Quit,
}

type InputRequest = (&'static str, String, Option<serde_json::Value>);

pub(in crate::service::cmd) fn watch(
    flags: &super::super::args::Flags,
) -> Result<i32, super::super::args::Usage> {
    let client = super::super::transport::server(flags)?;
    let interval = parse_watch_interval(flags)?;
    let iterations = flags
        .get("--iterations")
        .map_or(Ok(0_u64), |value| value.parse::<u64>())
        .map_err(|_| {
            super::super::args::Usage("--iterations must be a non-negative integer".into())
        })?;
    let (sender, receiver) = std::sync::mpsc::sync_channel::<String>(WATCH_CHANNEL_CAPACITY);
    let reader_handle = spawn_stdin_reader(sender);
    let outcome = run_watch_loop(&client, &receiver, interval, iterations);
    drop(receiver);
    if let Some(handle) = reader_handle
        && handle.is_finished()
        && handle.join().is_err()
    {
        crate::log::warn("watch.stdin_reader_panicked", serde_json::json!({}));
    }
    outcome
}

fn parse_watch_interval(
    flags: &super::super::args::Flags,
) -> Result<u64, super::super::args::Usage> {
    let interval = flags
        .get("--interval")
        .map_or(Ok(DEFAULT_WATCH_INTERVAL_SECS), |value| {
            value.parse::<u64>()
        })
        .map_err(|_| super::super::args::Usage("--interval must be a positive integer".into()))?;
    if interval == 0 || interval > MAX_WATCH_INTERVAL_SECS {
        return Err(super::super::args::Usage(
            "--interval must be between 1 and 3600 seconds".into(),
        ));
    }
    Ok(interval)
}

fn spawn_stdin_reader(
    sender: std::sync::mpsc::SyncSender<String>,
) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("kiln-fleet-watch-stdin".into())
        .spawn(move || read_stdin_lines(&sender))
        .ok()
}

fn read_stdin_lines(sender: &std::sync::mpsc::SyncSender<String>) {
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if sender.send(line).is_err() {
            break;
        }
    }
}

fn run_watch_loop(
    client: &crate::client::ApiClient,
    receiver: &std::sync::mpsc::Receiver<String>,
    interval: u64,
    iterations: u64,
) -> Result<i32, super::super::args::Usage> {
    let mut seen = 0_u64;
    let mut notice = String::new();
    loop {
        let body = match super::super::transport::overview(client) {
            Ok(snapshot) => super::dashboard(&snapshot),
            Err(error) => format!("Fleet unavailable: {error}\n"),
        };
        print!(
            "\x1b[2J\x1b[H{body}\n{notice}\nUpdated {}s\nCommands: renew ID FENCE [MINUTES] | release ID FENCE [NOTE] | answer ID TEXT | cancel ID REASON | quit",
            crate::log::now_ms() / MS_PER_SEC
        );
        std::io::stdout()
            .flush()
            .map_err(|_| super::super::args::Usage("cannot write the watch display".into()))?;
        seen += 1;
        if iterations != 0 && seen >= iterations {
            return Ok(super::super::EXIT_OK);
        }
        match wait_for_input(receiver, interval) {
            WaitOutcome::Quit => return Ok(super::super::EXIT_OK),
            WaitOutcome::Refresh => {}
            WaitOutcome::Input(line) => notice = run_input(client, &line),
        }
    }
}

fn wait_for_input(receiver: &std::sync::mpsc::Receiver<String>, interval: u64) -> WaitOutcome {
    let interval_ms = interval.saturating_mul(MS_PER_SEC);
    let deadline_ms = crate::runtime::now_monotonic_ms().saturating_add(interval_ms);
    loop {
        let remaining_ms = deadline_ms.saturating_sub(crate::runtime::now_monotonic_ms());
        if remaining_ms == 0 {
            return WaitOutcome::Refresh;
        }
        let remaining = std::time::Duration::from_millis(remaining_ms);
        match receiver.recv_timeout(remaining) {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.eq_ignore_ascii_case("quit") || trimmed.eq_ignore_ascii_case("q") {
                    return WaitOutcome::Quit;
                }
                if trimmed.is_empty() {
                    continue;
                }
                return WaitOutcome::Input(trimmed.to_owned());
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return WaitOutcome::Refresh,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(remaining);
                return WaitOutcome::Refresh;
            }
        }
    }
}

fn run_input(client: &crate::client::ApiClient, line: &str) -> String {
    let request = match build_input_request(line) {
        Ok(request) => request,
        Err(message) => return message,
    };
    match client.request(request.0, &request.1, request.2.as_ref()) {
        Ok((status, value)) => format!("{status} {value}"),
        Err(error) => error,
    }
}

fn build_claim_input(
    command: &str,
    identity: &str,
    parts: &mut std::str::SplitN<'_, char>,
) -> Result<InputRequest, String> {
    let Some(fence) = parts.next().and_then(|value| value.parse::<u64>().ok()) else {
        let syntax = if command == "renew" {
            "renew needs ID FENCE [MINUTES]"
        } else {
            "release needs ID FENCE [NOTE]"
        };
        return Err(syntax.into());
    };
    if !super::super::args::is_hex_identity(identity) {
        return Err(format!(
            "{command} needs a 64-character lowercase hex claim id"
        ));
    }
    let mut body = serde_json::json!({ "fence": fence });
    if command == "renew" {
        if let Some(minutes) = parts.next().and_then(|value| value.parse::<u64>().ok())
            && let Some(object) = body.as_object_mut()
        {
            object.insert("lease_minutes".into(), serde_json::json!(minutes));
        }
    } else if let Some(note) = parts.next().filter(|note| !note.trim().is_empty())
        && let Some(object) = body.as_object_mut()
    {
        object.insert("note".into(), serde_json::json!(note));
    }
    Ok((
        "POST",
        format!("/v1/claims/{identity}/{command}"),
        Some(body),
    ))
}

fn build_input_request(line: &str) -> Result<InputRequest, String> {
    let mut parts = line.splitn(4, ' ');
    let Some(command) = parts.next() else {
        return Err("No command.".into());
    };
    let identity = parts.next().unwrap_or("");
    match command {
        "help" => Err(
            "renew ID FENCE [MINUTES] | release ID FENCE [NOTE] | answer ID TEXT | cancel ID REASON | quit"
                .into(),
        ),
        "renew" | "release" => build_claim_input(command, identity, &mut parts),
        "answer" => {
            let Some(text) = parts.next().filter(|text| !text.trim().is_empty()) else {
                return Err("answer needs ID TEXT".into());
            };
            if !super::super::args::is_hex_identity(identity) {
                return Err("answer needs a 64-character lowercase hex decision id".into());
            }
            Ok((
                "POST",
                format!("/v1/decisions/{identity}/answer"),
                Some(serde_json::json!({ "text": text })),
            ))
        }
        "cancel" => {
            let Some(reason) = parts.next().filter(|reason| !reason.trim().is_empty()) else {
                return Err("cancel needs ID REASON".into());
            };
            if !super::super::args::is_hex_identity(identity) {
                return Err("cancel needs a 64-character lowercase hex attempt id".into());
            }
            Ok((
                "POST",
                format!("/v1/attempts/{identity}/cancel"),
                Some(serde_json::json!({ "reason": reason })),
            ))
        }
        other => Err(format!("Unknown command {other}. Type help.")),
    }
}
