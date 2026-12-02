const MAX_CAIRN_COUNT_SCAN: u32 = 4096;
const MAX_REMOTES_PER_COPY: usize = 8;

pub(super) fn read_git_remotes(repo: &git2::Repository) -> Vec<String> {
    let Ok(names) = repo.remotes() else {
        return Vec::new();
    };
    let cap = MAX_REMOTES_PER_COPY;
    let mut out = Vec::with_capacity(cap);
    for name in names.iter().flatten().flatten() {
        if out.len() >= cap {
            break;
        }
        let Ok(remote) = repo.find_remote(name) else {
            continue;
        };
        let Ok(url) = remote.url() else {
            continue;
        };
        if has_embedded_credentials(url) || url.chars().any(char::is_control) {
            continue;
        }
        let owned = url.to_owned();
        if !out.contains(&owned) {
            out.push(owned);
        }
    }
    out
}

fn has_embedded_credentials(url: &str) -> bool {
    if let Some((_, rest)) = url.split_once("://") {
        let authority = rest.split('/').next().unwrap_or(rest);
        if authority.contains('@') && !url.starts_with("ssh://git@") {
            return true;
        }
    }
    false
}

pub(super) fn read_pijul_channel(path: &std::path::Path) -> Option<String> {
    let config_path = path.join(".pijul").join("config");
    let text = std::fs::read_to_string(config_path).ok()?;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("current_channel")
            && let Some((_, val)) = rest.split_once('=')
        {
            let channel = val.trim().trim_matches('"').trim_matches('\'');
            if !channel.is_empty() && !channel.chars().any(char::is_control) {
                return Some(channel.to_owned());
            }
        }
    }
    None
}

pub(super) fn read_pijul_remotes(path: &std::path::Path) -> Vec<String> {
    let config_path = path.join(".pijul").join("config");
    let Ok(text) = std::fs::read_to_string(config_path) else {
        return Vec::new();
    };
    let cap = MAX_REMOTES_PER_COPY;
    let mut remotes = Vec::with_capacity(cap);
    for line in text.lines() {
        if remotes.len() >= cap {
            break;
        }
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("default_remote")
            && let Some((_, val)) = rest.split_once('=')
        {
            let remote = val.trim().trim_matches('"').trim_matches('\'');
            if !remote.is_empty() && !has_embedded_credentials(remote) {
                remotes.push(remote.to_owned());
            }
        }
    }
    remotes
}

pub(super) fn count_cairn_changes(repo_path: &std::path::Path) -> u32 {
    let changes_dir = repo_path.join(".cairn").join("changes");
    let Ok(entries) = std::fs::read_dir(&changes_dir) else {
        return 0;
    };
    let mut count = 0_u32;
    for entry in entries {
        if count >= MAX_CAIRN_COUNT_SCAN {
            break;
        }
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') || name_str == "archive" {
            continue;
        }
        if super::is_plain_dir(&entry.path()) {
            count = count.saturating_add(1);
        }
    }
    count
}
