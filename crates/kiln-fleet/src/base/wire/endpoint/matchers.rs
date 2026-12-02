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
    let (host_part, path_part) = split_remote_host_and_path(trimmed)?;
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

fn split_remote_host_and_path(trimmed: &str) -> Option<(&str, &str)> {
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        if scheme.is_empty() {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        return Some((strip_numeric_port(host_port), path));
    }
    if let Some((left, path)) = split_scp_remote(trimmed) {
        let host = left.rsplit_once('@').map_or(left, |(_, h)| h);
        return Some((host, path));
    }
    let (host, path) = trimmed.split_once('/')?;
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    Some((host, path))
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

pub(super) fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

pub(super) fn pattern_specificity(pattern: &str) -> Option<(u8, usize)> {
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
