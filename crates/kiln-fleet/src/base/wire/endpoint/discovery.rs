use std::io::Read;

const GIT_QUERY_POLL_MS: u64 = 10;
const GIT_QUERY_MAX_POLLS: u32 = 200;
const MAX_GIT_OUTPUT_BYTES: u64 = 4 * 1_024;
const MAX_GIT_OUTPUT_LIMIT: usize = 4 * 1_024;
const MAX_HOSTS_CONFIG_LIMIT: usize = 64 * 1_024;

/// One configured host entry in `~/.config/kiln/hosts.toml`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct HostEntry {
    pub url: String,
    #[serde(default = "crate::runtime::default_none")]
    pub token: Option<String>,
    #[serde(default = "crate::runtime::default_empty_vec")]
    pub remotes: Vec<String>,
}

/// Multi-server configuration loaded from `~/.config/kiln/hosts.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct HostsConfig {
    #[serde(default = "crate::runtime::default_none")]
    pub default_host: Option<String>,
    #[serde(default = "crate::runtime::default_empty_map")]
    pub hosts: std::collections::BTreeMap<String, HostEntry>,
}

/// Resolved server URL, optional Bearer token, and provenance label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedServer {
    pub url: String,
    pub token: Option<String>,
    pub source: String,
}

/// Explicit inputs for [`resolve_server_from_inputs`].
#[derive(Clone, Copy, Debug)]
pub struct ServerResolutionInputs<'a> {
    pub cli_server: Option<&'a str>,
    pub env_server: Option<&'a str>,
    pub env_token: Option<&'a str>,
    pub git_config_url: Option<&'a str>,
    pub origin_remotes: &'a [String],
    pub hosts_config: Option<&'a HostsConfig>,
}

fn token_for_url(
    env_token: Option<&str>,
    url: &str,
    hosts_config: Option<&HostsConfig>,
) -> Option<String> {
    if let Some(token) = super::matchers::non_empty(env_token) {
        return Some(token.to_owned());
    }
    let target = url.trim_end_matches('/');
    hosts_config.and_then(|cfg| {
        cfg.hosts.values().find_map(|entry| {
            if entry.url.trim().trim_end_matches('/') == target {
                super::matchers::non_empty(entry.token.as_deref()).map(str::to_owned)
            } else {
                None
            }
        })
    })
}

/// Resolve server URL and optional Bearer token using strict precedence.
#[must_use]
pub fn resolve_server_from_inputs(inputs: &ServerResolutionInputs<'_>) -> Option<ResolvedServer> {
    if let Some(url) = super::matchers::non_empty(inputs.cli_server) {
        return Some(ResolvedServer {
            url: url.to_owned(),
            token: token_for_url(inputs.env_token, url, inputs.hosts_config),
            source: "--server".to_owned(),
        });
    }
    if let Some(url) = super::matchers::non_empty(inputs.env_server) {
        return Some(ResolvedServer {
            url: url.to_owned(),
            token: token_for_url(inputs.env_token, url, inputs.hosts_config),
            source: format!("env:{}", super::SERVER_ENVIRONMENT),
        });
    }
    if let Some(url) = super::matchers::non_empty(inputs.git_config_url) {
        return Some(ResolvedServer {
            url: url.to_owned(),
            token: token_for_url(inputs.env_token, url, inputs.hosts_config),
            source: "git:kiln.url".to_owned(),
        });
    }
    resolve_from_hosts_config(
        inputs.hosts_config?,
        inputs.origin_remotes,
        inputs.env_token,
    )
}

fn resolve_from_hosts_config(
    cfg: &HostsConfig,
    origin_remotes: &[String],
    env_token: Option<&str>,
) -> Option<ResolvedServer> {
    let normalized_remotes: Vec<String> = origin_remotes
        .iter()
        .filter_map(|raw| super::matchers::normalize_git_remote(raw))
        .collect();
    let mut best_match: Option<((u8, usize), &str, &HostEntry)> = None;
    for (name, entry) in &cfg.hosts {
        if super::matchers::non_empty(Some(entry.url.as_str())).is_none() {
            continue;
        }
        for remote in &normalized_remotes {
            for pattern in &entry.remotes {
                if super::matchers::remote_matches_pattern(remote, pattern)
                    && let Some(spec) = super::matchers::pattern_specificity(pattern)
                {
                    let should_replace =
                        best_match.is_none_or(|(best_spec, _, _)| spec > best_spec);
                    if should_replace {
                        best_match = Some((spec, name.as_str(), entry));
                    }
                }
            }
        }
    }
    if let Some((_, name, entry)) = best_match
        && let Some(url) = super::matchers::non_empty(Some(entry.url.as_str()))
    {
        return Some(ResolvedServer {
            url: url.to_owned(),
            token: super::matchers::non_empty(env_token)
                .or_else(|| super::matchers::non_empty(entry.token.as_deref()))
                .map(str::to_owned),
            source: format!("hosts.toml:{name}"),
        });
    }
    let default_name = super::matchers::non_empty(cfg.default_host.as_deref())?;
    let entry = cfg.hosts.get(default_name)?;
    let url = super::matchers::non_empty(Some(entry.url.as_str()))?;
    Some(ResolvedServer {
        url: url.to_owned(),
        token: super::matchers::non_empty(env_token)
            .or_else(|| super::matchers::non_empty(entry.token.as_deref()))
            .map(str::to_owned),
        source: format!("hosts.toml:{default_name} (default)"),
    })
}

fn hosts_config_path() -> Option<std::path::PathBuf> {
    if let Some(xdg) = crate::runtime::env_var("XDG_CONFIG_HOME")
        && let Some(dir) = super::matchers::non_empty(Some(xdg.as_str()))
    {
        return Some(std::path::Path::new(dir).join("kiln").join("hosts.toml"));
    }
    let home = crate::runtime::env_var("HOME")?;
    let home = super::matchers::non_empty(Some(home.as_str()))?;
    Some(
        std::path::Path::new(home)
            .join(".config")
            .join("kiln")
            .join("hosts.toml"),
    )
}

fn load_hosts_config_from_path(path: &std::path::Path) -> Option<HostsConfig> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(super::MAX_HOSTS_CONFIG_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_HOSTS_CONFIG_LIMIT {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    toml::from_str::<HostsConfig>(text).ok()
}

fn terminate_git_child(child: &mut std::process::Child) {
    if child.kill().is_err() {
        // Already exited.
    }
    if child.wait().is_err() {
        // Already reaped.
    }
}

fn run_git_query(args: &[&str]) -> Option<String> {
    let mut child = std::process::Command::new("git")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let mut exited = None;
    for _ in 0..GIT_QUERY_MAX_POLLS {
        match child.try_wait() {
            Ok(Some(status)) => {
                exited = Some(status);
                break;
            }
            Ok(None) => {
                std::thread::sleep(std::time::Duration::from_millis(GIT_QUERY_POLL_MS));
            }
            Err(_) => {
                terminate_git_child(&mut child);
                return None;
            }
        }
    }
    let Some(status) = exited else {
        terminate_git_child(&mut child);
        return None;
    };
    if !status.success() {
        return None;
    }
    let mut buf = Vec::new();
    stdout
        .take(MAX_GIT_OUTPUT_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_GIT_OUTPUT_LIMIT {
        return None;
    }
    let text = std::str::from_utf8(&buf).ok()?.trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
}

/// Discover the target fleet server and optional Bearer token from CLI flag,
/// environment, cwd git metadata, and `hosts.toml`.
#[must_use]
pub fn discover_server_from_cwd(cli_server: Option<&str>) -> Option<ResolvedServer> {
    let env_server = crate::runtime::env_var(super::SERVER_ENVIRONMENT)
        .filter(|v| !v.trim().is_empty())
        .or_else(|| crate::runtime::env_var("KILN_URL").filter(|v| !v.trim().is_empty()));
    let env_token = crate::runtime::env_var(super::TOKEN_ENVIRONMENT);
    let hosts_config = hosts_config_path().and_then(|path| load_hosts_config_from_path(&path));
    let (git_config_url, origin_remotes) = if super::matchers::non_empty(cli_server).is_none()
        && super::matchers::non_empty(env_server.as_deref()).is_none()
    {
        let kiln_url = run_git_query(&["config", "--get", "kiln.url"]);
        let remotes = run_git_query(&["remote", "get-url", "origin"])
            .map(|out| out.lines().map(str::to_owned).collect())
            .unwrap_or_default();
        (kiln_url, remotes)
    } else {
        (None, Vec::new())
    };
    resolve_server_from_inputs(&ServerResolutionInputs {
        cli_server,
        env_server: env_server.as_deref(),
        env_token: env_token.as_deref(),
        git_config_url: git_config_url.as_deref(),
        origin_remotes: &origin_remotes,
        hosts_config: hosts_config.as_ref(),
    })
}
