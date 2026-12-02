//! Pure parsers for read-only Git, Jujutsu, and Pijul inspection outputs.

struct RemoteList {
    items: Vec<String>,
}

impl RemoteList {
    const fn new() -> Self {
        Self { items: Vec::new() }
    }

    fn push_bounded(&mut self, url: &str) -> bool {
        if url.is_empty() || url.chars().any(char::is_control) {
            return false;
        }
        if self.items.len() >= super::types::MAX_REMOTES_PER_COPY {
            return true;
        }
        if !self.items.iter().any(|existing| existing == url) {
            self.items.push(url.to_owned());
        }
        self.items.len() >= super::types::MAX_REMOTES_PER_COPY
    }
}

/// Pure: extract deduplicated remote URLs from `git remote -v` output.
#[must_use]
pub fn parse_git_remote_v(output: &str) -> Vec<String> {
    let mut remotes = RemoteList::new();
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        if parts.next().is_none() {
            continue;
        }
        let Some(url) = parts.next() else {
            continue;
        };
        if remotes.push_bounded(url) {
            break;
        }
    }
    remotes.items
}

/// Pure: extract deduplicated remote URLs from `.git/config` INI text.
#[must_use]
pub fn parse_git_config_remotes(config_text: &str) -> Vec<String> {
    let mut is_in_remote_section = false;
    let mut remotes = RemoteList::new();
    for raw_line in config_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(is_remote_header) = parse_ini_remote_header(line) {
            is_in_remote_section = is_remote_header;
            continue;
        }
        if !is_in_remote_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("url")
            && remotes.push_bounded(value.trim().trim_matches('"'))
        {
            break;
        }
    }
    remotes.items
}

fn parse_ini_remote_header(line: &str) -> Option<bool> {
    if !line.starts_with('[') || !line.ends_with(']') {
        return None;
    }
    let inner = line
        .get(1..line.len().saturating_sub(1))
        .unwrap_or("")
        .trim();
    let is_remote = inner
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("remote"))
        && inner
            .as_bytes()
            .get(6)
            .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'"');
    Some(is_remote)
}

/// Pure: extract remotes from `.pijul/config` if configured.
#[must_use]
pub fn parse_pijul_config_remotes(config_text: &str) -> Vec<String> {
    let mut remotes = RemoteList::new();
    for raw_line in config_text.lines() {
        let line = raw_line.trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("default_remote")
            && remotes.push_bounded(value.trim().trim_matches('"'))
        {
            break;
        }
    }
    remotes.items
}

/// Pure: determine working tree dirty status from `git status --porcelain=v1`.
#[must_use]
pub fn parse_git_status_dirty(porcelain: &str) -> bool {
    porcelain.lines().any(|line| !line.is_empty())
}

/// Pure: parse `<behind>\t<ahead>` from `git rev-list --left-right --count @{upstream}...HEAD`.
#[must_use]
pub fn parse_git_ahead_behind(counts: &str) -> (Option<u32>, Option<u32>) {
    let mut parts = counts.split_whitespace();
    let (Some(behind), Some(ahead), None) = (parts.next(), parts.next(), parts.next()) else {
        return (None, None);
    };
    match (ahead.parse::<u32>(), behind.parse::<u32>()) {
        (Ok(ahead_count), Ok(behind_count)) => (Some(ahead_count), Some(behind_count)),
        (Err(_), _) | (_, Err(_)) => (None, None),
    }
}

/// Pure: parse `.git/HEAD` content into `(detached_commit, branch_name)`.
#[must_use]
pub fn parse_git_head_file(head_text: &str) -> (Option<String>, Option<String>) {
    let trimmed = head_text.trim();
    if let Some(target) = trimmed.strip_prefix("ref:") {
        let ref_name = target.trim();
        let branch = ref_name
            .strip_prefix("refs/heads/")
            .unwrap_or(ref_name)
            .to_owned();
        if branch.is_empty() {
            (None, None)
        } else {
            (None, Some(branch))
        }
    } else if is_commit_hex(trimmed) {
        (Some(trimmed.to_owned()), None)
    } else {
        (None, None)
    }
}

/// Pure: parse `jj log -r @` tab-delimited template output.
#[must_use]
pub fn parse_jj_log_line(output: &str) -> (Option<String>, Option<String>, Option<bool>) {
    let Some(line) = output.lines().find(|entry| !entry.trim().is_empty()) else {
        return (None, None, None);
    };
    let mut parts = line.split('\t');
    let commit = parts
        .next()
        .map(str::trim)
        .filter(|value| is_commit_hex(value))
        .map(str::to_owned);
    let dirty = match parts.next().map(str::trim) {
        Some("true") => Some(false),
        Some("false") => Some(true),
        Some(_) | None => None,
    };
    let direct_bookmarks = parts.next().unwrap_or("");
    let parent_bookmarks = parts.next().unwrap_or("");
    let bookmark = first_nonempty_csv(direct_bookmarks)
        .or_else(|| first_nonempty_csv(parent_bookmarks))
        .map(str::to_owned);
    (commit, bookmark, dirty)
}

fn first_nonempty_csv(raw: &str) -> Option<&str> {
    raw.split(',')
        .map(str::trim)
        .find(|token| !token.is_empty())
}

/// Pure: parse the active `* <channel>` line from `pijul channel`.
#[must_use]
pub fn parse_pijul_channel(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        line.trim()
            .strip_prefix("* ")
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    })
}

/// Pure: parse the newest change hash from `pijul log --limit 1`.
#[must_use]
pub fn parse_pijul_log_hash(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("Change:")
            .or_else(|| trimmed.strip_prefix("change:"))?;
        let token = rest.trim();
        (!token.is_empty()).then(|| token.to_owned())
    })
}

/// Pure: lowercase SHA-1 (40) or SHA-256 (64) hex object identifier.
#[must_use]
pub fn is_commit_hex(value: &str) -> bool {
    super::types::COMMIT_HEX_LENGTHS.contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
