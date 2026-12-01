//! Minimal HTTP/1.1 JSON client for the CLI and the MCP server. They reach
//! Kiln only through the fleet API.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

pub const CONNECT_TIMEOUT_MS: u64 = 5_000;
pub const RESPONSE_TIMEOUT_MS: u64 = 60_000;
pub const MAX_RESPONSE_BYTES: u64 = 4 * 1_024 * 1_024;
pub const MAX_HOSTS_CONFIG_BYTES: u64 = 64 * 1_024;
const GIT_QUERY_TIMEOUT_MS: u64 = 2_000;
const GIT_QUERY_POLL_MS: u64 = 10;
const MAX_GIT_OUTPUT_BYTES: u64 = 4 * 1_024;
/// Environment variable naming the default server.
pub const SERVER_ENVIRONMENT: &str = "KILN_FLEET_SERVER";
/// Environment variable providing the optional Bearer token.
pub const TOKEN_ENVIRONMENT: &str = "KILN_FLEET_TOKEN";
const SCHEME: &str = "http://";

/// One configured host entry in `~/.config/kiln/hosts.toml`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct HostEntry {
    pub url: String,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub remotes: Vec<String>,
}

/// Multi-server configuration loaded from `~/.config/kiln/hosts.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct HostsConfig {
    #[serde(default)]
    pub default_host: Option<String>,
    #[serde(default)]
    pub hosts: BTreeMap<String, HostEntry>,
}

/// Resolved server URL, optional Bearer token, and provenance label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedServer {
    pub url: String,
    pub token: Option<String>,
    pub source: String,
}

/// One API endpoint, `http://host:port`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiClient {
    authority: String,
    bearer_token: Option<String>,
}

impl ApiClient {
    /// # Errors
    /// Refuses anything but `http://host:port` with an optional trailing `/`.
    pub fn new(server: &str) -> Result<Self, String> {
        let authority = server
            .strip_prefix(SCHEME)
            .ok_or("server must be an http:// URL")?
            .trim_end_matches('/');
        if authority.is_empty()
            || authority.contains('/')
            || authority.contains('@')
            || authority
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte == b' ')
            || authority
                .rsplit_once(':')
                .is_none_or(|(_, port)| port.parse::<u16>().is_err())
        {
            return Err("server must be http://host:port".to_owned());
        }
        Ok(Self {
            authority: authority.to_owned(),
            bearer_token: None,
        })
    }

    /// Attach or clear an optional Bearer token sent in `Authorization`.
    #[must_use]
    pub fn with_bearer_token(mut self, token: Option<String>) -> Self {
        self.bearer_token = token;
        self
    }

    fn build_request_head(
        &self,
        method: &str,
        path: &str,
        include_content_headers: bool,
        content_length: usize,
    ) -> Result<String, String> {
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nConnection: close\r\n",
            self.authority
        );
        if let Some(token) = &self.bearer_token {
            if token.trim().is_empty() || token.chars().any(char::is_control) {
                return Err("bearer token must be non-empty without control characters".to_owned());
            }
            head.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        if include_content_headers {
            head.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {content_length}\r\n"
            ));
        }
        head.push_str("\r\n");
        Ok(head)
    }

    /// Send one request and return the status and JSON body.
    ///
    /// # Errors
    /// Returns a diagnostic for connection failures and malformed responses;
    /// an HTTP error status is a successful exchange.
    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), String> {
        let payload = match body {
            Some(body) => serde_json::to_vec(body).map_err(|error| error.to_string())?,
            None => Vec::new(),
        };
        let head = self.build_request_head(
            method,
            path,
            body.is_some() || method == "POST",
            payload.len(),
        )?;
        let address = self
            .authority
            .to_socket_addrs()
            .map_err(|error| format!("cannot resolve {}: {error}", self.authority))?
            .next()
            .ok_or_else(|| format!("cannot resolve {}", self.authority))?;
        let mut stream =
            TcpStream::connect_timeout(&address, Duration::from_millis(CONNECT_TIMEOUT_MS))
                .map_err(|error| format!("cannot reach {}: {error}", self.authority))?;
        let timeout = Some(Duration::from_millis(RESPONSE_TIMEOUT_MS));
        stream
            .set_read_timeout(timeout)
            .map_err(|error| error.to_string())?;
        stream
            .set_write_timeout(timeout)
            .map_err(|error| error.to_string())?;
        stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(&payload))
            .and_then(|()| stream.flush())
            .map_err(|error| format!("cannot send the request: {error}"))?;
        let mut response = Vec::new();
        stream
            .take(MAX_RESPONSE_BYTES.saturating_add(1))
            .read_to_end(&mut response)
            .map_err(|error| format!("cannot read the response: {error}"))?;
        if u64::try_from(response.len()).unwrap_or(u64::MAX) > MAX_RESPONSE_BYTES {
            return Err("response exceeds its bound".to_owned());
        }
        parse_response(&response)
    }

    /// Send one request and return the HTTP status and raw UTF-8 body text.
    ///
    /// Used for non-JSON endpoints such as Prometheus `/v1/metrics` and bounded
    /// SSE snapshots (`/v1/machines/{name}/windows/{pane}/stream`).
    ///
    /// # Errors
    /// Returns a diagnostic for connection failures or non-UTF-8 responses.
    pub fn request_text(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        read_timeout_ms: Option<u64>,
        max_bytes: u64,
    ) -> Result<(u16, String), String> {
        let payload = match body {
            Some(body) => serde_json::to_vec(body).map_err(|error| error.to_string())?,
            None => Vec::new(),
        };
        let head = self.build_request_head(
            method,
            path,
            body.is_some() || method == "POST",
            payload.len(),
        )?;
        let address = self
            .authority
            .to_socket_addrs()
            .map_err(|error| format!("cannot resolve {}: {error}", self.authority))?
            .next()
            .ok_or_else(|| format!("cannot resolve {}", self.authority))?;
        let mut stream =
            TcpStream::connect_timeout(&address, Duration::from_millis(CONNECT_TIMEOUT_MS))
                .map_err(|error| format!("cannot reach {}: {error}", self.authority))?;
        let r_timeout = Some(Duration::from_millis(
            read_timeout_ms.unwrap_or(RESPONSE_TIMEOUT_MS),
        ));
        let w_timeout = Some(Duration::from_millis(RESPONSE_TIMEOUT_MS));
        stream
            .set_read_timeout(r_timeout)
            .map_err(|error| error.to_string())?;
        stream
            .set_write_timeout(w_timeout)
            .map_err(|error| error.to_string())?;
        stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(&payload))
            .and_then(|()| stream.flush())
            .map_err(|error| format!("cannot send the request: {error}"))?;
        let bound = max_bytes.min(MAX_RESPONSE_BYTES);
        let mut response = Vec::new();
        let mut limited = stream.take(bound);
        let mut chunk = [0_u8; 4096];
        loop {
            match limited.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if let Some(slice) = chunk.get(..n) {
                        response.extend_from_slice(slice);
                    }
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) && !response.is_empty() =>
                {
                    break;
                }
                Err(error) => return Err(format!("cannot read the response: {error}")),
            }
        }
        parse_text_response(&response)
    }
}

/// Normalize a git remote URL (`git@host:org/repo.git`, `ssh://...`,
/// `https://...`, trailing `/`) to lowercase ASCII `host/org/repo`.
#[must_use]
pub fn normalize_git_remote(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let (host_part, path_part) = if let Some((scheme, rest)) = trimmed.split_once("://") {
        if scheme.is_empty() {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        (strip_numeric_port(host_port), path)
    } else if let Some((left, path)) = split_scp_remote(trimmed) {
        let host = left.rsplit_once('@').map_or(left, |(_, h)| h);
        (host, path)
    } else if let Some((host, path)) = trimmed.split_once('/') {
        let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
        (host, path)
    } else {
        return None;
    };

    let host = host_part.trim();
    if host.is_empty() {
        return None;
    }
    let mut path = path_part.trim_matches('/');
    if path.len() >= 4
        && path
            .get(path.len().saturating_sub(4)..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".git"))
    {
        path = path.get(..path.len().saturating_sub(4))?.trim_matches('/');
    }
    if path.is_empty() {
        return None;
    }
    Some(format!(
        "{}/{}",
        host.to_ascii_lowercase(),
        path.to_ascii_lowercase()
    ))
}

fn split_scp_remote(raw: &str) -> Option<(&str, &str)> {
    let colon_pos = raw.find(':')?;
    if let Some(slash_pos) = raw.find('/')
        && slash_pos < colon_pos
    {
        return None;
    }
    raw.split_once(':')
}

fn strip_numeric_port(host_port: &str) -> &str {
    if host_port.starts_with('[') {
        return host_port;
    }
    match host_port.rsplit_once(':') {
        Some((host, port))
            if !host.is_empty() && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) =>
        {
            host
        }
        _ => host_port,
    }
}

/// Match a normalized remote (`host/org/repo`) against an exact pattern,
/// `*`, or `host/org/*` trailing wildcard (case-insensitive ASCII).
#[must_use]
pub fn remote_matches_pattern(normalized_remote: &str, pattern: &str) -> bool {
    let remote = normalized_remote.trim();
    let pat = pattern.trim();
    if remote.is_empty() || pat.is_empty() {
        return false;
    }
    if pat == "*" {
        return true;
    }
    if let Some(prefix) = pat.strip_suffix("/*") {
        if prefix.is_empty() {
            return false;
        }
        return remote.len() > prefix.len().saturating_add(1)
            && remote
                .get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            && remote.as_bytes().get(prefix.len()) == Some(&b'/');
    }
    remote.eq_ignore_ascii_case(pat)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn pattern_specificity(pattern: &str) -> Option<(u8, usize)> {
    let pat = pattern.trim();
    if pat.is_empty() {
        return None;
    }
    if pat == "*" {
        return Some((0, 0));
    }
    if let Some(prefix) = pat.strip_suffix("/*") {
        if prefix.is_empty() {
            return None;
        }
        return Some((1, prefix.len()));
    }
    Some((2, pat.len()))
}

fn token_for_url(
    env_token: Option<&str>,
    url: &str,
    hosts_config: Option<&HostsConfig>,
) -> Option<String> {
    if let Some(token) = non_empty(env_token) {
        return Some(token.to_owned());
    }
    let target = url.trim_end_matches('/');
    hosts_config.and_then(|cfg| {
        cfg.hosts.values().find_map(|entry| {
            if entry.url.trim().trim_end_matches('/') == target {
                non_empty(entry.token.as_deref()).map(str::to_owned)
            } else {
                None
            }
        })
    })
}

/// Resolve server URL and optional Bearer token using strict precedence:
/// 1. `cli_server` (`--server`)
/// 2. `env_server` (`KILN_FLEET_SERVER`)
/// 3. `git_config_url` (`git config kiln.url`)
/// 4. `hosts_config` entry whose `remotes` matches any normalized `origin_remotes`
/// 5. `hosts_config` `default_host` entry
#[must_use]
pub fn resolve_server_from_inputs(
    cli_server: Option<&str>,
    env_server: Option<&str>,
    env_token: Option<&str>,
    git_config_url: Option<&str>,
    origin_remotes: &[String],
    hosts_config: Option<&HostsConfig>,
) -> Option<ResolvedServer> {
    if let Some(url) = non_empty(cli_server) {
        return Some(ResolvedServer {
            url: url.to_owned(),
            token: token_for_url(env_token, url, hosts_config),
            source: "--server".to_owned(),
        });
    }
    if let Some(url) = non_empty(env_server) {
        return Some(ResolvedServer {
            url: url.to_owned(),
            token: token_for_url(env_token, url, hosts_config),
            source: format!("env:{SERVER_ENVIRONMENT}"),
        });
    }
    if let Some(url) = non_empty(git_config_url) {
        return Some(ResolvedServer {
            url: url.to_owned(),
            token: token_for_url(env_token, url, hosts_config),
            source: "git:kiln.url".to_owned(),
        });
    }
    let cfg = hosts_config?;
    let normalized_remotes: Vec<String> = origin_remotes
        .iter()
        .filter_map(|raw| normalize_git_remote(raw))
        .collect();
    let mut best_match: Option<((u8, usize), &str, &HostEntry)> = None;
    for (name, entry) in &cfg.hosts {
        if non_empty(Some(entry.url.as_str())).is_none() {
            continue;
        }
        for remote in &normalized_remotes {
            for pattern in &entry.remotes {
                if remote_matches_pattern(remote, pattern)
                    && let Some(spec) = pattern_specificity(pattern)
                {
                    let replace = best_match.is_none_or(|(best_spec, _, _)| spec > best_spec);
                    if replace {
                        best_match = Some((spec, name.as_str(), entry));
                    }
                }
            }
        }
    }
    if let Some((_, name, entry)) = best_match
        && let Some(url) = non_empty(Some(entry.url.as_str()))
    {
        return Some(ResolvedServer {
            url: url.to_owned(),
            token: non_empty(env_token)
                .or_else(|| non_empty(entry.token.as_deref()))
                .map(str::to_owned),
            source: format!("hosts.toml:{name}"),
        });
    }
    let default_name = non_empty(cfg.default_host.as_deref())?;
    let entry = cfg.hosts.get(default_name)?;
    let url = non_empty(Some(entry.url.as_str()))?;
    Some(ResolvedServer {
        url: url.to_owned(),
        token: non_empty(env_token)
            .or_else(|| non_empty(entry.token.as_deref()))
            .map(str::to_owned),
        source: format!("hosts.toml:{default_name} (default)"),
    })
}

fn hosts_config_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && let Some(dir) = non_empty(Some(xdg.as_str()))
    {
        return Some(Path::new(dir).join("kiln").join("hosts.toml"));
    }
    let home = std::env::var("HOME").ok()?;
    let home = non_empty(Some(home.as_str()))?;
    Some(
        Path::new(home)
            .join(".config")
            .join("kiln")
            .join("hosts.toml"),
    )
}

fn load_hosts_config_from_path(path: &Path) -> Option<HostsConfig> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_HOSTS_CONFIG_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_HOSTS_CONFIG_BYTES {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    toml::from_str::<HostsConfig>(text).ok()
}

fn run_git_query(args: &[&str]) -> Option<String> {
    let mut child = Command::new("git")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let deadline = Instant::now() + Duration::from_millis(GIT_QUERY_TIMEOUT_MS);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(GIT_QUERY_POLL_MS));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let mut buf = Vec::new();
    stdout
        .take(MAX_GIT_OUTPUT_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if u64::try_from(buf.len()).unwrap_or(u64::MAX) > MAX_GIT_OUTPUT_BYTES {
        return None;
    }
    let text = std::str::from_utf8(&buf).ok()?.trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
}

/// Discover the target fleet server and optional Bearer token from CLI flag,
/// environment (`KILN_FLEET_SERVER`, `KILN_FLEET_TOKEN`), cwd git metadata
/// (`git config --get kiln.url`, `git remote get-url origin`), and
/// `$XDG_CONFIG_HOME/kiln/hosts.toml` / `~/.config/kiln/hosts.toml`.
#[must_use]
pub fn discover_server_from_cwd(cli_server: Option<&str>) -> Option<ResolvedServer> {
    let env_server = std::env::var(SERVER_ENVIRONMENT).ok();
    let env_token = std::env::var(TOKEN_ENVIRONMENT).ok();
    let hosts_config = hosts_config_path().and_then(|path| load_hosts_config_from_path(&path));
    let (git_config_url, origin_remotes) =
        if non_empty(cli_server).is_none() && non_empty(env_server.as_deref()).is_none() {
            let kiln_url = run_git_query(&["config", "--get", "kiln.url"]);
            let remotes = run_git_query(&["remote", "get-url", "origin"])
                .map(|out| out.lines().map(str::to_owned).collect())
                .unwrap_or_default();
            (kiln_url, remotes)
        } else {
            (None, Vec::new())
        };
    resolve_server_from_inputs(
        cli_server,
        env_server.as_deref(),
        env_token.as_deref(),
        git_config_url.as_deref(),
        &origin_remotes,
        hosts_config.as_ref(),
    )
}

fn parse_response(bytes: &[u8]) -> Result<(u16, Value), String> {
    let split = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("response has no header terminator")?;
    let head = std::str::from_utf8(bytes.get(..split).unwrap_or_default())
        .map_err(|_| "response head is not UTF-8")?;
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse::<u16>().ok())
        .ok_or("response has no status")?;
    let body = bytes.get(split.saturating_add(4)..).unwrap_or_default();
    let value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(body).map_err(|_| "response body is not JSON")?
    };
    Ok((status, value))
}

fn parse_text_response(bytes: &[u8]) -> Result<(u16, String), String> {
    let split = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("response has no header terminator")?;
    let head = std::str::from_utf8(bytes.get(..split).unwrap_or_default())
        .map_err(|_| "response head is not UTF-8")?;
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse::<u16>().ok())
        .ok_or("response has no status")?;
    let body = bytes.get(split.saturating_add(4)..).unwrap_or_default();
    let text = String::from_utf8_lossy(body).into_owned();
    Ok((status, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_must_be_plain_http_authorities() {
        assert!(ApiClient::new("http://127.0.0.1:8095").is_ok());
        assert!(ApiClient::new("http://[::1]:8095/").is_ok());
        assert!(ApiClient::new("http://aspen3.example.ts.net:8095").is_ok());
        for bad in [
            "https://x:1",
            "http://x",
            "http://x:1/v1",
            "127.0.0.1:8095",
            "http://u@x:1",
        ] {
            assert!(ApiClient::new(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse_response(b"HTTP/1.1 409 Conflict\r\nA: b\r\n\r\n{\"x\":1}"),
            Ok((409, serde_json::json!({"x": 1})))
        );
        assert!(parse_response(b"garbage").is_err());
    }

    #[test]
    fn normalizes_git_remotes_and_rejects_invalid_inputs() {
        assert_eq!(
            normalize_git_remote("git@github.com:Owner/Repo.git"),
            Some("github.com/owner/repo".to_owned())
        );
        assert_eq!(
            normalize_git_remote("ssh://git@github.com/Owner/Repo.git"),
            Some("github.com/owner/repo".to_owned())
        );
        assert_eq!(
            normalize_git_remote("ssh://git@github.com:2222/Owner/Repo.git"),
            Some("github.com/owner/repo".to_owned())
        );
        assert_eq!(
            normalize_git_remote("https://github.com/Owner/Repo.git"),
            Some("github.com/owner/repo".to_owned())
        );
        assert_eq!(
            normalize_git_remote("https://github.com/Owner/Repo/"),
            Some("github.com/owner/repo".to_owned())
        );
        assert_eq!(
            normalize_git_remote("  https://token@GitHub.com/OnixResearch/Kiln  "),
            Some("github.com/onixresearch/kiln".to_owned())
        );
        assert_eq!(
            normalize_git_remote("github.com/OnixResearch/Kiln"),
            Some("github.com/onixresearch/kiln".to_owned())
        );

        for bad in [
            "",
            "   ",
            "not-a-remote",
            "https://github.com/",
            "git@github.com:",
            "https://github.com/owner/repo\n",
            "https://github.com/owner/repo with-space",
        ] {
            assert_eq!(normalize_git_remote(bad), None, "expected None for {bad:?}");
        }
    }

    #[test]
    fn remote_pattern_matching_supports_exact_and_wildcards() {
        assert!(remote_matches_pattern("github.com/onixresearch/kiln", "*"));
        assert!(remote_matches_pattern(
            "github.com/onixresearch/kiln",
            "github.com/OnixResearch/Kiln"
        ));
        assert!(remote_matches_pattern(
            "github.com/onixresearch/kiln",
            "github.com/OnixResearch/*"
        ));
        assert!(remote_matches_pattern(
            "github.com/onixresearch/sub/kiln",
            "github.com/*"
        ));

        assert!(!remote_matches_pattern("", "*"));
        assert!(!remote_matches_pattern("github.com/onixresearch/kiln", ""));
        assert!(!remote_matches_pattern(
            "github.com/onixresearch/kiln",
            "/*"
        ));
        assert!(!remote_matches_pattern(
            "github.com/onixresearch-other/kiln",
            "github.com/onixresearch/*"
        ));
        assert!(!remote_matches_pattern(
            "github.com/onixresearch",
            "github.com/onixresearch/*"
        ));
        assert!(!remote_matches_pattern(
            "gitlab.com/onixresearch/kiln",
            "github.com/onixresearch/*"
        ));
    }

    #[test]
    fn parses_hosts_config_toml_and_rejects_invalid_toml() {
        let raw = r#"
default_host = "local"

[hosts.local]
url = "http://127.0.0.1:8095"

[hosts.prod]
url = "http://aspen1:8095"
token = "prod-secret"
remotes = ["github.com/onixresearch/*", "github.com/brittonr/nix-redox"]
"#;
        let parsed: HostsConfig =
            toml::from_str(raw).unwrap_or_else(|e| unreachable!("valid toml failed: {e}"));
        assert_eq!(parsed.default_host.as_deref(), Some("local"));
        assert_eq!(parsed.hosts.len(), 2);
        assert_eq!(
            parsed.hosts.get("prod"),
            Some(&HostEntry {
                url: "http://aspen1:8095".to_owned(),
                token: Some("prod-secret".to_owned()),
                remotes: vec![
                    "github.com/onixresearch/*".to_owned(),
                    "github.com/brittonr/nix-redox".to_owned(),
                ],
            })
        );
        assert_eq!(
            parsed.hosts.get("local"),
            Some(&HostEntry {
                url: "http://127.0.0.1:8095".to_owned(),
                token: None,
                remotes: Vec::new(),
            })
        );
        assert!(toml::from_str::<HostsConfig>("hosts = [not valid").is_err());
    }

    #[test]
    fn server_resolution_follows_strict_precedence() {
        let cfg: HostsConfig = toml::from_str(
            r#"
default_host = "default"

[hosts.catchall]
url = "http://catchall:8095"
token = "catchall-tok"
remotes = ["*"]

[hosts.default]
url = "http://default:8095"
token = "default-tok"

[hosts.onix]
url = "http://onix:8095"
token = "onix-tok"
remotes = ["github.com/OnixResearch/*"]
"#,
        )
        .unwrap_or_else(|e| unreachable!("{e}"));

        let remotes = vec!["git@github.com:OnixResearch/kiln.git".to_owned()];

        // 1. CLI wins over everything, and env_token overrides host token.
        let r1 = resolve_server_from_inputs(
            Some("http://cli:8095"),
            Some("http://env:8095"),
            Some("env-tok"),
            Some("http://git:8095"),
            &remotes,
            Some(&cfg),
        );
        assert_eq!(
            r1,
            Some(ResolvedServer {
                url: "http://cli:8095".to_owned(),
                token: Some("env-tok".to_owned()),
                source: "--server".to_owned(),
            })
        );

        // 2. Env server wins over git config and hosts.toml.
        let r2 = resolve_server_from_inputs(
            Some("   "),
            Some("http://env:8095"),
            None,
            Some("http://git:8095"),
            &remotes,
            Some(&cfg),
        );
        assert_eq!(
            r2,
            Some(ResolvedServer {
                url: "http://env:8095".to_owned(),
                token: None,
                source: "env:KILN_FLEET_SERVER".to_owned(),
            })
        );

        // 3. Git config kiln.url wins over hosts.toml remote match.
        let r3 = resolve_server_from_inputs(
            None,
            None,
            None,
            Some("http://onix:8095"),
            &remotes,
            Some(&cfg),
        );
        assert_eq!(
            r3,
            Some(ResolvedServer {
                url: "http://onix:8095".to_owned(),
                token: Some("onix-tok".to_owned()),
                source: "git:kiln.url".to_owned(),
            })
        );

        // 4. hosts.toml remote match beats default_host and prefers specific wildcard over "*".
        let r4 = resolve_server_from_inputs(None, None, None, None, &remotes, Some(&cfg));
        assert_eq!(
            r4,
            Some(ResolvedServer {
                url: "http://onix:8095".to_owned(),
                token: Some("onix-tok".to_owned()),
                source: "hosts.toml:onix".to_owned(),
            })
        );

        // env_token overrides matched HostEntry.token.
        let r4_env_tok = resolve_server_from_inputs(
            None,
            None,
            Some("override-tok"),
            None,
            &remotes,
            Some(&cfg),
        );
        assert_eq!(
            r4_env_tok.as_ref().and_then(|s| s.token.as_deref()),
            Some("override-tok")
        );

        // 5. Fallback to default_host when no remotes match.
        let cfg_no_catchall: HostsConfig = toml::from_str(
            r#"
default_host = "default"

[hosts.default]
url = "http://default:8095"
token = "default-tok"

[hosts.onix]
url = "http://onix:8095"
remotes = ["github.com/OnixResearch/*"]
"#,
        )
        .unwrap_or_else(|e| unreachable!("{e}"));
        let r5 = resolve_server_from_inputs(
            None,
            None,
            None,
            None,
            &["https://gitlab.com/other/repo.git".to_owned()],
            Some(&cfg_no_catchall),
        );
        assert_eq!(
            r5,
            Some(ResolvedServer {
                url: "http://default:8095".to_owned(),
                token: Some("default-tok".to_owned()),
                source: "hosts.toml:default (default)".to_owned(),
            })
        );

        // 6. None when nothing matches and no default_host.
        let empty_cfg = HostsConfig::default();
        assert_eq!(
            resolve_server_from_inputs(None, None, None, None, &remotes, Some(&empty_cfg)),
            None
        );
    }

    #[test]
    fn bearer_token_header_formats_and_rejects_control_char_injection() {
        let client = ApiClient::new("http://127.0.0.1:8095")
            .unwrap_or_else(|e| unreachable!("{e}"))
            .with_bearer_token(Some("valid-secret-123".to_owned()));
        let head = client
            .build_request_head("GET", "/v1/health", false, 0)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert!(head.contains("Authorization: Bearer valid-secret-123\r\n"));

        let no_token = ApiClient::new("http://127.0.0.1:8095")
            .unwrap_or_else(|e| unreachable!("{e}"))
            .with_bearer_token(None);
        let no_auth_head = no_token
            .build_request_head("GET", "/v1/health", false, 0)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert!(!no_auth_head.contains("Authorization:"));

        for bad in [
            "",
            "   ",
            "tok\r\nEvil: 1",
            "tok\n",
            "tok\r",
            "tok\x00",
            "tok\x7f",
        ] {
            let bad_client = ApiClient::new("http://127.0.0.1:8095")
                .unwrap_or_else(|e| unreachable!("{e}"))
                .with_bearer_token(Some(bad.to_owned()));
            assert!(
                bad_client.request("GET", "/v1/health", None).is_err(),
                "expected injection rejection for {bad:?}"
            );
        }
    }
}
