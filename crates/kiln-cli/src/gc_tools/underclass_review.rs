//! Cross-vendor review CLI targeting the local `underclass` OpenAI-compatible API.

use crate::gc_tools::util::write_file_plain;
use serde_json::{Map, Value, json};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

pub const DEFAULT_URL: &str = "http://127.0.0.1:18081/v1/chat/completions";
pub const DEFAULT_MODEL: &str = "gpt-6.2-astra";
pub const DEFAULT_MAX_BYTES: usize = 120_000;
pub const DEFAULT_MAX_TOKENS: u64 = 4096;
pub const DEFAULT_TIMEOUT_SECS: f64 = 180.0;
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 64 * 1024;

const USAGE: &str = "\
usage: kiln-underclass-review --prompt-file <path> [options]

options:
  --url <url>                  Chat completions endpoint URL
  --model <id>                 Model ID to request (default: gpt-6.2-astra)
  --prompt-file <path>         Path to system/instructions markdown file (required)
  --input <path>               Input file to include with path header (repeatable)
  --max-bytes <n>              Maximum UTF-8 byte budget for bundled inputs (default: 120000)
  --require-complete           Fail non-zero if any input would be truncated or omitted
  --require-model-attribution  Fail non-zero unless raw line 1 equals 'reviewed by <model>'
  --out <path>                 Optional output path to write review markdown
  --max-tokens <n>             Maximum completion tokens (default: 4096)
  --timeout <secs>             Overall HTTP request timeout in seconds (default: 180)
  --temperature <float>        Optional sampling temperature (omitted by default)
";

#[derive(Debug)]
struct ReviewArgs {
    url: Option<String>,
    model: String,
    prompt_file: Option<String>,
    inputs: Vec<String>,
    max_bytes: i64,
    require_complete: bool,
    require_model_attribution: bool,
    out: Option<String>,
    max_tokens: i64,
    timeout: f64,
    temperature: Option<f64>,
}

impl Default for ReviewArgs {
    fn default() -> Self {
        Self {
            url: None,
            model: String::from(DEFAULT_MODEL),
            prompt_file: None,
            inputs: Vec::new(),
            max_bytes: DEFAULT_MAX_BYTES as i64,
            require_complete: false,
            require_model_attribution: false,
            out: None,
            max_tokens: DEFAULT_MAX_TOKENS as i64,
            timeout: DEFAULT_TIMEOUT_SECS,
            temperature: None,
        }
    }
}

fn truncate_valid_utf8(utf8_bytes: &[u8], limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    if utf8_bytes.len() <= limit {
        return String::from_utf8_lossy(utf8_bytes).into_owned();
    }
    let mut end = limit;
    while end > 0 {
        if let Some(slice) = utf8_bytes.get(..end)
            && let Ok(s) = std::str::from_utf8(slice)
        {
            return s.to_owned();
        }
        end = end.saturating_sub(1);
    }
    String::new()
}

fn stream_read_bounded(path: &Path, max_read_bytes: usize) -> Result<(Vec<u8>, bool), String> {
    let mut file =
        File::open(path).map_err(|err| format!("failed to open {}: {err}", path.display()))?;
    let mut out = Vec::new();
    let mut remaining = max_read_bytes;
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    while remaining > 0 {
        let want = READ_CHUNK_BYTES.min(remaining);
        let Some(slice) = buf.get_mut(..want) else {
            break;
        };
        let n = file
            .read(slice)
            .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        if n == 0 {
            return Ok((out, false));
        }
        if let Some(read_bytes) = slice.get(..n) {
            out.extend_from_slice(read_bytes);
        }
        remaining = remaining.saturating_sub(n);
    }
    let mut probe = [0u8; 1];
    let more = file
        .read(&mut probe)
        .map_err(|err| format!("failed to probe {}: {err}", path.display()))?
        > 0;
    Ok((out, more))
}

#[derive(Debug)]
pub enum BundleError {
    Truncated(String),
    Io(String),
}

pub fn bundle_inputs(
    input_paths: &[String],
    max_bytes: usize,
    require_complete: bool,
) -> Result<String, BundleError> {
    if input_paths.is_empty() {
        return Ok(String::from(
            "No input files were supplied. Perform the review per the system instructions.\n",
        ));
    }

    let marker = format!("\n[TRUNCATED: exceeded --max-bytes={max_bytes}]\n");
    let marker_utf8 = marker.as_bytes();
    let mut out_bytes: Vec<u8> = Vec::new();

    for raw_path in input_paths {
        let header = format!("=== INPUT: {raw_path} ===\n");
        let footer = "\n";
        let header_utf8 = header.as_bytes();
        let footer_utf8 = footer.as_bytes();

        let remaining = max_bytes.saturating_sub(out_bytes.len());
        let body_max_raw = remaining
            .saturating_sub(header_utf8.len())
            .saturating_sub(footer_utf8.len());
        let (raw_chunk, has_more) =
            stream_read_bounded(Path::new(raw_path), body_max_raw).map_err(BundleError::Io)?;

        let body_text = String::from_utf8_lossy(&raw_chunk);
        let body_utf8 = body_text.as_bytes();

        let total_needed = out_bytes
            .len()
            .saturating_add(header_utf8.len())
            .saturating_add(body_utf8.len())
            .saturating_add(footer_utf8.len());
        let fits_completely = !has_more && total_needed <= max_bytes;
        if fits_completely {
            out_bytes.extend_from_slice(header_utf8);
            out_bytes.extend_from_slice(body_utf8);
            out_bytes.extend_from_slice(footer_utf8);
            continue;
        }

        if require_complete {
            return Err(BundleError::Truncated(format!(
                "input {raw_path:?} would be truncated or omitted under --max-bytes={max_bytes}"
            )));
        }

        if marker_utf8.len() >= max_bytes {
            return Ok(truncate_valid_utf8(marker_utf8, max_bytes));
        }

        let content_budget = max_bytes.saturating_sub(marker_utf8.len());
        if out_bytes.len() >= content_budget {
            let prefix = truncate_valid_utf8(&out_bytes, content_budget);
            return Ok(format!("{prefix}{marker}"));
        }

        let avail = content_budget.saturating_sub(out_bytes.len());
        let mut current_piece =
            Vec::with_capacity(header_utf8.len().saturating_add(body_utf8.len()));
        current_piece.extend_from_slice(header_utf8);
        current_piece.extend_from_slice(body_utf8);
        let existing_str = String::from_utf8_lossy(&out_bytes);
        let tail = truncate_valid_utf8(&current_piece, avail);
        return Ok(format!("{existing_str}{tail}{marker}"));
    }

    Ok(String::from_utf8_lossy(&out_bytes).into_owned())
}

pub fn model_matches(requested: &str, returned: Option<&str>) -> bool {
    let Some(ret_raw) = returned else {
        return false;
    };
    let req = requested.trim().to_ascii_lowercase();
    let ret = ret_raw.trim().to_ascii_lowercase();
    if req.is_empty() || ret.is_empty() {
        return false;
    }
    if ret == req {
        return true;
    }
    let req_base = req.strip_prefix("underclass/").unwrap_or(&req);
    let ret_base = ret.strip_prefix("underclass/").unwrap_or(&ret);
    if ret_base == req_base {
        return true;
    }
    let Some(suffix) = ret_base
        .strip_prefix(req_base)
        .and_then(|s| s.strip_prefix('-'))
    else {
        return false;
    };
    let mut chars = suffix.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_digit() && chars.all(|c| c.is_ascii_digit() || c == '.' || c == '-')
}

pub fn extract_review_text(payload: &Value, expected_model: &str) -> Result<String, String> {
    let Some(obj) = payload.as_object() else {
        return Err(String::from("API response JSON is not an object"));
    };

    let returned_model = obj.get("model").and_then(Value::as_str);
    if !model_matches(expected_model, returned_model) {
        return Err(format!(
            "API response model mismatch: requested {expected_model:?}, got {:?}",
            obj.get("model")
        ));
    }

    let Some(choices) = obj.get("choices").and_then(Value::as_array) else {
        return Err(String::from(
            "API response missing non-empty 'choices' array",
        ));
    };
    let Some(first) = choices.first().and_then(Value::as_object) else {
        return Err(String::from(
            "API response missing non-empty 'choices' array",
        ));
    };

    let finish_reason = first.get("finish_reason").and_then(Value::as_str);
    if !matches!(finish_reason, Some("stop" | "end_turn")) {
        return Err(format!(
            "API response incomplete finish_reason: {:?} (expected one of [\"end_turn\", \"stop\"])",
            first.get("finish_reason")
        ));
    }

    let Some(message) = first.get("message").and_then(Value::as_object) else {
        return Err(String::from(
            "API response choices[0] missing 'message' object",
        ));
    };
    let text = match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => {
            let mut segments = String::new();
            for item in items {
                match item {
                    Value::Object(m) => {
                        if let Some(Value::String(t)) = m.get("text") {
                            segments.push_str(t);
                        }
                    }
                    Value::String(s) => segments.push_str(s),
                    _ => {}
                }
            }
            segments
        }
        _ => return Err(String::from("API response message missing text 'content'")),
    };

    if text.trim().is_empty() {
        return Err(String::from("API response returned empty review content"));
    }
    Ok(text)
}

pub fn has_exact_model_attribution(text: &str, model: &str) -> bool {
    let expected = format!("reviewed by {model}");
    let first_line = text.split('\n').next().unwrap_or("").trim_end_matches('\r');
    first_line == expected
}

pub fn ensure_reviewed_by_prefix(text: &str, model: &str) -> String {
    let expected = format!("reviewed by {model}");
    let mut out = if has_exact_model_attribution(text, model) {
        text.to_owned()
    } else {
        format!("{expected}\n\n{}", text.trim_start())
    };
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn read_response_bounded(
    mut reader: impl Read,
    deadline: Instant,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    loop {
        if Instant::now() >= deadline {
            return Err(String::from(
                "overall request deadline exceeded while reading response",
            ));
        }
        let max_want = max_bytes
            .saturating_sub(out.len())
            .saturating_add(1)
            .min(READ_CHUNK_BYTES);
        let Some(slice) = buf.get_mut(..max_want) else {
            break;
        };
        let n = reader
            .read(slice)
            .map_err(|err| format!("response read error: {err}"))?;
        if n == 0 {
            break;
        }
        if let Some(chunk) = slice.get(..n) {
            out.extend_from_slice(chunk);
        }
        if out.len() > max_bytes {
            return Err(format!(
                "API response exceeded maximum allowed size ({max_bytes} bytes)"
            ));
        }
    }
    Ok(out)
}

use super::util::next_flag_value;

fn parse_args(args: &[String]) -> Result<ReviewArgs, String> {
    let mut parsed = ReviewArgs::default();
    let mut i = 0usize;
    while let Some(arg) = args.get(i) {
        if arg == "--url" {
            parsed.url = Some(next_flag_value(args, &mut i, "--url")?);
        } else if let Some(v) = arg.strip_prefix("--url=") {
            parsed.url = Some(v.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--model" {
            parsed.model = next_flag_value(args, &mut i, "--model")?;
        } else if let Some(v) = arg.strip_prefix("--model=") {
            parsed.model = v.to_owned();
            i = i.saturating_add(1);
        } else if arg == "--prompt-file" {
            parsed.prompt_file = Some(next_flag_value(args, &mut i, "--prompt-file")?);
        } else if let Some(v) = arg.strip_prefix("--prompt-file=") {
            parsed.prompt_file = Some(v.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--input" {
            parsed
                .inputs
                .push(next_flag_value(args, &mut i, "--input")?);
        } else if let Some(v) = arg.strip_prefix("--input=") {
            parsed.inputs.push(v.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--max-bytes" {
            let v = next_flag_value(args, &mut i, "--max-bytes")?;
            parsed.max_bytes = v
                .parse::<i64>()
                .map_err(|_| format!("invalid --max-bytes integer: {v}"))?;
        } else if let Some(v) = arg.strip_prefix("--max-bytes=") {
            parsed.max_bytes = v
                .parse::<i64>()
                .map_err(|_| format!("invalid --max-bytes integer: {v}"))?;
            i = i.saturating_add(1);
        } else if arg == "--require-complete" {
            parsed.require_complete = true;
            i = i.saturating_add(1);
        } else if arg == "--require-model-attribution" {
            parsed.require_model_attribution = true;
            i = i.saturating_add(1);
        } else if arg == "--out" {
            parsed.out = Some(next_flag_value(args, &mut i, "--out")?);
        } else if let Some(v) = arg.strip_prefix("--out=") {
            parsed.out = Some(v.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--max-tokens" {
            let v = next_flag_value(args, &mut i, "--max-tokens")?;
            parsed.max_tokens = v
                .parse::<i64>()
                .map_err(|_| format!("invalid --max-tokens integer: {v}"))?;
        } else if let Some(v) = arg.strip_prefix("--max-tokens=") {
            parsed.max_tokens = v
                .parse::<i64>()
                .map_err(|_| format!("invalid --max-tokens integer: {v}"))?;
            i = i.saturating_add(1);
        } else if arg == "--timeout" {
            let v = next_flag_value(args, &mut i, "--timeout")?;
            parsed.timeout = v
                .parse::<f64>()
                .map_err(|_| format!("invalid --timeout float: {v}"))?;
        } else if let Some(v) = arg.strip_prefix("--timeout=") {
            parsed.timeout = v
                .parse::<f64>()
                .map_err(|_| format!("invalid --timeout float: {v}"))?;
            i = i.saturating_add(1);
        } else if arg == "--temperature" {
            let v = next_flag_value(args, &mut i, "--temperature")?;
            parsed.temperature = Some(
                v.parse::<f64>()
                    .map_err(|_| format!("invalid --temperature float: {v}"))?,
            );
        } else if let Some(v) = arg.strip_prefix("--temperature=") {
            parsed.temperature = Some(
                v.parse::<f64>()
                    .map_err(|_| format!("invalid --temperature float: {v}"))?,
            );
            i = i.saturating_add(1);
        } else {
            return Err(format!("unknown argument: {arg}"));
        }
    }
    if parsed.prompt_file.is_none() {
        return Err(String::from("--prompt-file is required"));
    }
    Ok(parsed)
}

fn validate_args(args: &ReviewArgs) -> Vec<String> {
    let mut errors = Vec::new();
    if args.max_bytes <= 0 {
        errors.push(String::from("--max-bytes must be > 0"));
    }
    if args.max_tokens <= 0 {
        errors.push(String::from("--max-tokens must be > 0"));
    }
    if !args.timeout.is_finite() || args.timeout <= 0.0 {
        errors.push(String::from("--timeout must be a finite number > 0"));
    }
    if let Some(temp) = args.temperature
        && !temp.is_finite()
    {
        errors.push(String::from("--temperature must be a finite number"));
    }
    errors
}

pub fn run(args: &[String]) -> i32 {
    if args.first().is_some_and(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return 0;
    }

    let parsed = match parse_args(args) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("kiln-underclass-review: {err}");
            return 2;
        }
    };

    let arg_errors = validate_args(&parsed);
    if !arg_errors.is_empty() {
        for err in arg_errors {
            eprintln!("kiln-underclass-review: {err}");
        }
        return 2;
    }

    let url = parsed
        .url
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("UNDERCLASS_URL")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| String::from(DEFAULT_URL));

    let prompt_file = parsed.prompt_file.as_deref().unwrap_or("");
    let system_prompt = match fs::read(prompt_file) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(err) => {
            eprintln!("kiln-underclass-review: failed to read --prompt-file {prompt_file}: {err}");
            return 1;
        }
    };

    let max_bytes = usize::try_from(parsed.max_bytes).unwrap_or(DEFAULT_MAX_BYTES);
    let user_content = match bundle_inputs(&parsed.inputs, max_bytes, parsed.require_complete) {
        Ok(content) => content,
        Err(BundleError::Truncated(msg)) => {
            eprintln!("kiln-underclass-review: {msg}");
            return 1;
        }
        Err(BundleError::Io(msg)) => {
            eprintln!("kiln-underclass-review: failed to read --input file: {msg}");
            return 1;
        }
    };

    let mut req_map = Map::new();
    req_map.insert(String::from("max_tokens"), json!(parsed.max_tokens));
    req_map.insert(
        String::from("messages"),
        json!([
            {"content": system_prompt, "role": "system"},
            {"content": user_content, "role": "user"},
        ]),
    );
    req_map.insert(String::from("model"), json!(parsed.model));
    if let Some(temp) = parsed.temperature {
        req_map.insert(String::from("temperature"), json!(temp));
    }
    let encoded_body = match serde_json::to_vec(&Value::Object(req_map)) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("kiln-underclass-review: failed to encode JSON request: {err}");
            return 1;
        }
    };

    let timeout_dur = Duration::from_secs_f64(parsed.timeout);
    let deadline = Instant::now() + timeout_dur;
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(timeout_dur)
        .build();

    let mut request = agent
        .post(&url)
        .set("Accept", "application/json")
        .set("Content-Type", "application/json");
    if let Ok(api_key) = std::env::var("UNDERCLASS_API_KEY")
        && !api_key.is_empty()
    {
        request = request.set("Authorization", &format!("Bearer {api_key}"));
    }

    let raw_resp = match request.send_bytes(&encoded_body) {
        Ok(resp) => {
            let status = resp.status();
            if !(200..300).contains(&status) {
                let loc = resp.header("Location").unwrap_or("");
                if (300..400).contains(&status) {
                    eprintln!(
                        "kiln-underclass-review: HTTP {status} redirect rejected from {url} -> {loc}"
                    );
                } else {
                    eprintln!("kiln-underclass-review: HTTP {status} from {url}");
                }
                return 1;
            }
            match read_response_bounded(resp.into_reader(), deadline, MAX_RESPONSE_BYTES) {
                Ok(b) => b,
                Err(err) => {
                    eprintln!("kiln-underclass-review: request to {url} failed: {err}");
                    return 1;
                }
            }
        }
        Err(ureq::Error::Status(code, resp)) => {
            let mut snippet_buf = Vec::new();
            let _ = resp.into_reader().take(512).read_to_end(&mut snippet_buf);
            let snippet = String::from_utf8_lossy(&snippet_buf).trim().to_owned();
            if snippet.is_empty() {
                eprintln!("kiln-underclass-review: HTTP {code} error from {url}");
            } else {
                eprintln!("kiln-underclass-review: HTTP {code} error from {url}: {snippet}");
            }
            return 1;
        }
        Err(ureq::Error::Transport(err)) => {
            eprintln!("kiln-underclass-review: request to {url} failed: {err}");
            return 1;
        }
    };

    let resp_text = String::from_utf8_lossy(&raw_resp);
    let parsed_json: Value = match serde_json::from_str(&resp_text) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("kiln-underclass-review: invalid API response: {err}");
            return 1;
        }
    };
    let review_text = match extract_review_text(&parsed_json, &parsed.model) {
        Ok(t) => t,
        Err(err) => {
            eprintln!("kiln-underclass-review: invalid API response: {err}");
            return 1;
        }
    };

    if parsed.require_model_attribution && !has_exact_model_attribution(&review_text, &parsed.model)
    {
        eprintln!(
            "kiln-underclass-review: raw model output missing exact line-1 attribution 'reviewed by {}'",
            parsed.model
        );
        return 1;
    }

    let final_output = ensure_reviewed_by_prefix(&review_text, &parsed.model);
    if let Some(ref out_path) = parsed.out
        && let Err(err) = write_file_plain(Path::new(out_path), final_output.as_bytes())
    {
        eprintln!("kiln-underclass-review: {err}");
        return 1;
    }

    print!("{final_output}");
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gc_tools::util::create_private_temp_dir;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    #[derive(Debug, Clone)]
    struct MockReply {
        status: u16,
        headers: Vec<(String, String)>,
        body: String,
    }

    #[derive(Debug, Default)]
    struct MockState {
        reply: Option<MockReply>,
        captured_bodies: Vec<Value>,
        redirect_hits: usize,
    }

    fn spawn_mock_server() -> Result<(String, Arc<Mutex<MockState>>, u16), String> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|err| format!("bind failed: {err}"))?;
        let port = listener
            .local_addr()
            .map_err(|err| format!("local_addr failed: {err}"))?
            .port();
        let state = Arc::new(Mutex::new(MockState::default()));
        let state_bg = Arc::clone(&state);

        thread::spawn(move || {
            for incoming in listener.incoming() {
                let Ok(mut stream) = incoming else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut reader = BufReader::new(match stream.try_clone() {
                    Ok(s) => s,
                    Err(_) => continue,
                });
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).is_err() {
                    continue;
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("").to_owned();
                let mut content_len = 0usize;
                loop {
                    let mut hline = String::new();
                    if reader.read_line(&mut hline).is_err() || hline == "\r\n" || hline.is_empty()
                    {
                        break;
                    }
                    if let Some((k, v)) = hline.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse::<usize>().unwrap_or(0);
                    }
                }
                let mut body_buf = vec![0u8; content_len];
                if content_len > 0 {
                    let _ = reader.read_exact(&mut body_buf);
                }

                let reply = {
                    let Ok(mut guard) = state_bg.lock() else {
                        continue;
                    };
                    if path == "/redirect-target" {
                        guard.redirect_hits = guard.redirect_hits.saturating_add(1);
                        MockReply {
                            status: 200,
                            headers: Vec::new(),
                            body: String::from("{}"),
                        }
                    } else {
                        if let Ok(v) = serde_json::from_slice::<Value>(&body_buf) {
                            guard.captured_bodies.push(v);
                        }
                        guard.reply.clone().unwrap_or(MockReply {
                            status: 200,
                            headers: Vec::new(),
                            body: String::from("{}"),
                        })
                    }
                };

                let mut resp = format!(
                    "HTTP/1.1 {} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    reply.status,
                    reply.body.len()
                );
                for (k, v) in reply.headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("\r\n");
                resp.push_str(&reply.body);
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        Ok((
            format!("http://127.0.0.1:{port}/v1/chat/completions"),
            state,
            port,
        ))
    }

    #[test]
    fn tcp_mock_happy_path_attribution_errors_budget_and_redirects() -> Result<(), String> {
        let tmp = create_private_temp_dir("kiln-underclass-test.")?;
        let prompt = tmp.join("prompt.md");
        let input_a = tmp.join("a.txt");
        let input_b = tmp.join("b.txt");
        fs::write(&prompt, "Review strictly for evidence gaps.").map_err(|e| e.to_string())?;
        fs::write(&input_a, "alpha evidence line\n").map_err(|e| e.to_string())?;
        fs::write(&input_b, "beta evidence line\n").map_err(|e| e.to_string())?;

        let (url, state, port) = spawn_mock_server()?;

        let set_reply =
            |status: u16, headers: Vec<(String, String)>, body: Value| -> Result<(), String> {
                let mut guard = state.lock().map_err(|_| String::from("lock poisoned"))?;
                guard.reply = Some(MockReply {
                    status,
                    headers,
                    body: body.to_string(),
                });
                Ok(())
            };

        // 1. Happy path: omits temperature, accepts underclass/<model>-<date> alias.
        set_reply(
            200,
            Vec::new(),
            json!({
                "model": "underclass/gpt-6.2-astra-2026-11-01",
                "choices": [{
                    "finish_reason": "stop",
                    "message": {
                        "role": "assistant",
                        "content": "## Verdict\nAUDIT_VERDICT=PASS\nAll checks grounded."
                    }
                }]
            }),
        )?;
        let out_md = tmp.join("review/out.md");
        let rc = run(&[
            "--url".into(),
            url.clone(),
            "--prompt-file".into(),
            prompt.to_string_lossy().into_owned(),
            "--input".into(),
            input_a.to_string_lossy().into_owned(),
            "--input".into(),
            input_b.to_string_lossy().into_owned(),
            "--require-complete".into(),
            "--max-tokens".into(),
            "1024".into(),
            "--out".into(),
            out_md.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 0);
        let out_text = fs::read_to_string(&out_md).map_err(|e| e.to_string())?;
        assert!(out_text.starts_with("reviewed by gpt-6.2-astra\n\n"));
        {
            let guard = state.lock().map_err(|_| String::from("lock poisoned"))?;
            let req = guard
                .captured_bodies
                .first()
                .ok_or_else(|| String::from("no captured request"))?;
            assert_eq!(req.get("model"), Some(&json!("gpt-6.2-astra")));
            assert!(req.get("temperature").is_none());
            assert_eq!(req.get("max_tokens"), Some(&json!(1024)));
        }

        // 2. --require-model-attribution fails when raw line 1 lacks exact attribution, without writing --out.
        let missing_out = tmp.join("should_not_exist.md");
        set_reply(
            200,
            Vec::new(),
            json!({
                "model": "gpt-6.2-astra",
                "choices": [{
                    "finish_reason": "stop",
                    "message": {"role": "assistant", "content": "  reviewed by gpt-6.2-astra  \n\nIndented."}
                }]
            }),
        )?;
        let rc_attr_fail = run(&[
            "--url".into(),
            url.clone(),
            "--prompt-file".into(),
            prompt.to_string_lossy().into_owned(),
            "--input".into(),
            input_a.to_string_lossy().into_owned(),
            "--require-model-attribution".into(),
            "--out".into(),
            missing_out.to_string_lossy().into_owned(),
        ]);
        assert_ne!(rc_attr_fail, 0);
        assert!(!missing_out.exists());

        // Exact line-1 attribution passes and does not duplicate.
        let exact_out = tmp.join("exact.md");
        set_reply(
            200,
            Vec::new(),
            json!({
                "model": "underclass/gpt-6.2-astra",
                "choices": [{
                    "finish_reason": "stop",
                    "message": {"role": "assistant", "content": "reviewed by underclass/gpt-6.2-astra\n\nExact echo ok."}
                }]
            }),
        )?;
        let rc_exact = run(&[
            "--url".into(),
            url.clone(),
            "--model".into(),
            "underclass/gpt-6.2-astra".into(),
            "--prompt-file".into(),
            prompt.to_string_lossy().into_owned(),
            "--input".into(),
            input_a.to_string_lossy().into_owned(),
            "--require-model-attribution".into(),
            "--out".into(),
            exact_out.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc_exact, 0);
        let exact_txt = fs::read_to_string(&exact_out).map_err(|e| e.to_string())?;
        assert_eq!(
            exact_txt
                .matches("reviewed by underclass/gpt-6.2-astra")
                .count(),
            1
        );

        // 3. Rejects finish_reason="length", non-string finish_reason, and mismatched models.
        set_reply(
            200,
            Vec::new(),
            json!({
                "model": "gpt-6.2-astra",
                "choices": [{
                    "finish_reason": "length",
                    "message": {"role": "assistant", "content": "Cut off..."}
                }]
            }),
        )?;
        assert_ne!(
            run(&[
                "--url".into(),
                url.clone(),
                "--prompt-file".into(),
                prompt.to_string_lossy().into_owned(),
                "--input".into(),
                input_a.to_string_lossy().into_owned(),
            ]),
            0
        );

        for bad_model in [
            "claude-opus-5-5-high",
            "gpt-6.2-astra-mini",
            "openai/gpt-6.2-astra",
        ] {
            assert!(!model_matches("gpt-6.2-astra", Some(bad_model)));
        }

        // 4. UTF-8 expansion budget and --require-complete without HTTP call.
        let bad_bin = tmp.join("bad.bin");
        fs::write(&bad_bin, vec![0xffu8; 200]).map_err(|e| e.to_string())?;
        let bundled = bundle_inputs(
            &[
                input_a.to_string_lossy().into_owned(),
                bad_bin.to_string_lossy().into_owned(),
            ],
            250,
            false,
        )
        .map_err(|e| format!("{e:?}"))?;
        assert!(bundled.len() <= 250);
        assert!(bundled.contains("TRUNCATED"));

        assert!(
            bundle_inputs(
                &[
                    input_a.to_string_lossy().into_owned(),
                    bad_bin.to_string_lossy().into_owned(),
                ],
                250,
                true,
            )
            .is_err()
        );

        // 5. Invalid numeric args exit 2.
        for bad_flag in [
            ["--max-bytes", "0"],
            ["--max-tokens", "0"],
            ["--timeout", "0"],
            ["--timeout", "nan"],
        ] {
            assert_eq!(
                run(&[
                    "--url".into(),
                    url.clone(),
                    "--prompt-file".into(),
                    prompt.to_string_lossy().into_owned(),
                    bad_flag[0].into(),
                    bad_flag[1].into(),
                ]),
                2
            );
        }

        // 6. HTTP 302 redirect is rejected and never followed.
        set_reply(
            302,
            vec![(
                String::from("Location"),
                format!("http://127.0.0.1:{port}/redirect-target"),
            )],
            json!({"error": "redirect"}),
        )?;
        assert_ne!(
            run(&[
                "--url".into(),
                url.clone(),
                "--prompt-file".into(),
                prompt.to_string_lossy().into_owned(),
                "--input".into(),
                input_a.to_string_lossy().into_owned(),
            ]),
            0
        );
        {
            let guard = state.lock().map_err(|_| String::from("lock poisoned"))?;
            assert_eq!(guard.redirect_hits, 0);
        }

        // 7. HTTP 502 error fails non-zero.
        set_reply(502, Vec::new(), json!({"error": "upstream unavailable"}))?;
        assert_ne!(
            run(&[
                "--url".into(),
                url,
                "--prompt-file".into(),
                prompt.to_string_lossy().into_owned(),
                "--input".into(),
                input_a.to_string_lossy().into_owned(),
            ]),
            0
        );

        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }
}
