//! Repo-root discovery, git remote `<owner>/<repo>` inference, diff collection,
//! and `.cairn/changes/<change>/tasks.md` file path extraction.

use std::io::Read as _;

const VCS_POLL_MS: u64 = 10;
const VCS_MAX_POLLS: u32 = 300;
const MAX_VCS_OUTPUT_BYTES: u64 = 512 * 1_024;
const MAX_VCS_OUTPUT_LIMIT: usize = 512 * 1_024;
const MAX_CAIRN_TASKS_BYTES: u64 = 256 * 1_024;
const MAX_CAIRN_TASKS_LIMIT: usize = 256 * 1_024;
const MAX_MARKDOWN_CANDIDATES: usize = 4_096;
const MAX_EXTRACTED_PATHS: usize = 512;
const MAX_PATH_DEPTH: usize = 128;
const KNOWN_ROOT_FILES: [&str; 4] = ["Cargo.toml", "Cargo.lock", "flake.nix", "flake.lock"];

/// Extract lowercase `<owner>/<repo>` from a git remote URL.
#[must_use]
pub(crate) fn infer_repo_from_remote_url(raw: &str) -> Option<String> {
    let normalized = crate::client::normalize_git_remote(raw)?;
    let (_host, owner_repo) = normalized.split_once('/')?;
    if !owner_repo.contains('/') || owner_repo.starts_with('/') || owner_repo.ends_with('/') {
        return None;
    }
    Some(owner_repo.to_owned())
}

/// Extract deduplicated repo-relative file paths referenced in a Cairn `tasks.md` file.
#[must_use]
pub(crate) fn extract_cairn_task_paths(markdown: &str) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for token in collect_markdown_candidates(markdown) {
        if out.len() >= MAX_EXTRACTED_PATHS {
            break;
        }
        if let Some(clean) = sanitize_task_path(&token)
            && seen.insert(clean.clone())
        {
            out.push(clean);
        }
    }
    out
}

fn collect_markdown_candidates(markdown: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    for (idx, part) in markdown.split('`').enumerate() {
        if candidates.len() >= MAX_MARKDOWN_CANDIDATES {
            break;
        }
        if idx % 2 == 0 {
            collect_link_targets(part, &mut candidates);
        }
        let remaining = MAX_MARKDOWN_CANDIDATES.saturating_sub(candidates.len());
        candidates.extend(part.split_whitespace().take(remaining).map(str::to_owned));
    }
    candidates
}

fn collect_link_targets(text: &str, out: &mut Vec<String>) {
    let mut rest = text;
    while out.len() < MAX_MARKDOWN_CANDIDATES
        && let Some(idx) = rest.find("](")
    {
        let Some(after) = rest.get(idx.saturating_add(2)..) else {
            break;
        };
        let Some(end) = after.find(')') else {
            break;
        };
        if let Some(target) = after.get(..end) {
            out.push(target.to_owned());
        }
        rest = after.get(end.saturating_add(1)..).unwrap_or("");
    }
}

fn sanitize_task_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(|ch: char| {
        matches!(
            ch,
            '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '\'' | '"' | '<' | '>' | '*' | ':'
        )
    });
    if trimmed.is_empty() || trimmed.contains("://") || trimmed.starts_with(['/', '-', '#', '@']) {
        return None;
    }
    let without_anchor = trimmed.split('#').next().unwrap_or(trimmed);
    let stripped = strip_line_suffix(without_anchor).trim_end_matches(['.', ',', ';', ':']);
    let normalized = super::units::normalize_rel_path(stripped);
    if normalized.is_empty()
        || normalized.contains("..")
        || normalized.chars().any(|ch| {
            ch.is_whitespace() || matches!(ch, '[' | ']' | '(' | ')' | '{' | '}' | '<' | '>' | '*')
        })
    {
        return None;
    }
    if KNOWN_ROOT_FILES.contains(&normalized.as_str()) {
        return Some(normalized);
    }
    let (head, tail) = normalized.rsplit_once('/')?;
    if head.is_empty() || tail.is_empty() || !tail.contains('.') {
        return None;
    }
    let ext = tail.rsplit('.').next().unwrap_or("");
    if ext.is_empty() || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    Some(normalized)
}

fn strip_line_suffix(mut input: &str) -> &str {
    while let Some((prefix, suffix)) = input.rsplit_once(':') {
        if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            input = prefix;
        } else {
            break;
        }
    }
    input
}

/// Walk up from `start` to locate a repository root containing `.git`, `.jj`, or `.cairn`.
#[must_use]
pub(crate) fn find_repo_root(start: &std::path::Path) -> Option<std::path::PathBuf> {
    let base = if start.is_file() {
        start.parent()?
    } else {
        start
    };
    let mut current = std::fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
    loop {
        if current.join(".git").exists()
            || current.join(".jj").exists()
            || current.join(".cairn").is_dir()
        {
            return Some(current);
        }
        current = current.parent()?.to_path_buf();
    }
}

/// Resolve the current working directory without calling ambient `std::env::current_dir`.
#[must_use]
pub(crate) fn working_dir() -> std::path::PathBuf {
    std::fs::canonicalize(std::path::Path::new("."))
        .ok()
        .or_else(|| crate::runtime::env_var("PWD").map(std::path::PathBuf::from))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

/// Resolve `file` to `(repo_root, repo_relative_path)`.
#[must_use]
pub(crate) fn resolve_file_in_repo(
    file: &std::path::Path,
    cwd: &std::path::Path,
) -> Option<(std::path::PathBuf, String)> {
    let abs_file = if file.is_absolute() {
        file.to_path_buf()
    } else {
        cwd.join(file)
    };
    let probe = abs_file.parent().unwrap_or(cwd);
    let root = find_repo_root(probe).or_else(|| find_repo_root(cwd))?;
    let canon_root = std::fs::canonicalize(&root).unwrap_or(root);
    let canon_file = canonicalize_allowing_missing(&abs_file);
    let rel = canon_file.strip_prefix(&canon_root).ok()?;
    let normalized = super::units::normalize_rel_path(&rel.to_string_lossy());
    (!normalized.is_empty()).then_some((canon_root, normalized))
}

fn canonicalize_allowing_missing(path: &std::path::Path) -> std::path::PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let mut suffix = Vec::new();
    let mut cursor = path;
    while suffix.len() < MAX_PATH_DEPTH
        && let Some(name) = cursor.file_name()
    {
        suffix.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            break;
        };
        if let Ok(mut canon) = std::fs::canonicalize(parent) {
            for component in suffix.into_iter().rev() {
                canon.push(component);
            }
            return canon;
        }
        cursor = parent;
    }
    path.to_path_buf()
}

/// Infer `<owner>/<repo>` from git remotes (`origin`, then `github`) inside `repo_root`.
#[must_use]
pub(crate) fn detect_repo_slug(repo_root: &std::path::Path) -> Option<String> {
    ["origin", "github"].into_iter().find_map(|remote| {
        run_query("git", repo_root, &["remote", "get-url", remote])
            .and_then(|url| infer_repo_from_remote_url(&url))
    })
}

/// Collect changed repo-relative files via `jj diff --name-only --from trunk()`,
/// falling back to `git diff --name-only HEAD`.
pub(crate) fn collect_diff_files(repo_root: &std::path::Path) -> Result<Vec<String>, String> {
    let raw = run_query(
        "jj",
        repo_root,
        &["diff", "--name-only", "--from", "trunk()"],
    )
    .or_else(|| run_query("git", repo_root, &["diff", "--name-only", "HEAD"]))
    .ok_or_else(|| "unable to read diff via jj or git".to_owned())?;
    Ok(parse_diff_lines(&raw))
}

/// Parse newline-delimited diff paths into deduplicated normalized repo-relative paths.
#[must_use]
pub(crate) fn parse_diff_lines(raw: &str) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for line in raw.lines() {
        if out.len() >= MAX_EXTRACTED_PATHS {
            break;
        }
        let normalized = super::units::normalize_rel_path(line);
        if !normalized.is_empty() && seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    out
}

/// Read `.cairn/changes/<change>/tasks.md` under `repo_root` and extract file paths.
pub(crate) fn read_cairn_task_files(
    repo_root: &std::path::Path,
    change: &str,
) -> Result<Vec<String>, String> {
    let path = repo_root
        .join(".cairn")
        .join("changes")
        .join(change)
        .join("tasks.md");
    let file = std::fs::File::open(&path)
        .map_err(|err| format!("failed to open {}: {err}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_CAIRN_TASKS_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    if bytes.len() > MAX_CAIRN_TASKS_LIMIT {
        return Err(format!("{} exceeds 256 KiB bound", path.display()));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| format!("{} is not valid UTF-8", path.display()))?;
    Ok(extract_cairn_task_paths(text))
}

fn run_query(program: &str, repo_root: &std::path::Path, args: &[&str]) -> Option<String> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .current_dir(repo_root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let status = wait_bounded(&mut child)?;
    if !status.success() {
        return None;
    }
    let mut buf = Vec::new();
    stdout
        .take(MAX_VCS_OUTPUT_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    (buf.len() <= MAX_VCS_OUTPUT_LIMIT)
        .then(|| std::str::from_utf8(&buf).ok().map(|s| s.trim().to_owned()))?
}

fn wait_bounded(child: &mut std::process::Child) -> Option<std::process::ExitStatus> {
    for _ in 0..VCS_MAX_POLLS {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(VCS_POLL_MS)),
            Err(_) => break,
        }
    }
    let _kill = child.kill();
    let _wait = child.wait();
    None
}
