//! Pure markdown checklist parsing, stage classification, summary extraction, and templates.

/// Pure task checklist parser extracting markdown task lines (`- [x]`, `* [ ]`,
/// `+ [X]`, `1. [ ]`, `1) [x]`) from `tasks.md` while ignoring fenced code blocks.
#[must_use]
pub fn parse_task_items(markdown: &str) -> Vec<super::model::TaskItem> {
    let mut items = Vec::new();
    let mut active_fence: Option<(u8, usize)> = None;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if let Some((fence_byte, fence_len)) = detect_fence_marker(trimmed) {
            match active_fence {
                Some((open_byte, open_len)) if open_byte == fence_byte && fence_len >= open_len => {
                    active_fence = None;
                }
                None => {
                    active_fence = Some((fence_byte, fence_len));
                }
                Some(_) => {}
            }
            continue;
        }
        if active_fence.is_some() {
            continue;
        }
        if let Some((is_done, text)) = parse_task_checkbox_line(trimmed) {
            if items.len() >= super::model::MAX_TASK_ITEMS {
                break;
            }
            let index = items.len();
            items.push(super::model::TaskItem {
                index,
                done: is_done,
                text,
            });
        }
    }
    items
}

fn detect_fence_marker(trimmed: &str) -> Option<(u8, usize)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&byte| byte == first).count();
    (len >= 3).then_some((first, len))
}

fn strip_list_marker(trimmed: &str) -> Option<&str> {
    let bytes = trimmed.as_bytes();
    let first = *bytes.first()?;
    if matches!(first, b'-' | b'*' | b'+') {
        let after = trimmed.get(1..)?;
        if after.starts_with(char::is_whitespace) {
            return Some(after.trim_start());
        }
        return None;
    }
    if first.is_ascii_digit() {
        let digits = bytes
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits > 6 {
            return None;
        }
        let delim = *bytes.get(digits)?;
        if delim == b'.' || delim == b')' {
            let after = trimmed.get(digits + 1..)?;
            if after.starts_with(char::is_whitespace) {
                return Some(after.trim_start());
            }
        }
    }
    None
}

fn parse_task_checkbox_line(trimmed: &str) -> Option<(bool, String)> {
    let after_marker = strip_list_marker(trimmed)?;
    let (is_done, rest) = if let Some(rest) = after_marker
        .strip_prefix("[x]")
        .or_else(|| after_marker.strip_prefix("[X]"))
    {
        (true, rest)
    } else {
        let rest = after_marker.strip_prefix("[ ]")?;
        (false, rest)
    };
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some((is_done, rest.trim().to_owned()))
    } else {
        None
    }
}

/// Pure stage classifier matching Cairn progression.
#[must_use]
pub fn classify_stage(
    is_archived: bool,
    proposal: &str,
    design: &str,
    tasks: &str,
    task_total: u32,
) -> super::model::CairnStage {
    if is_archived {
        return super::model::CairnStage::Archived;
    }
    let has_proposal = !proposal.trim().is_empty();
    let has_design = !design.trim().is_empty();
    let has_tasks = !tasks.trim().is_empty();
    if has_proposal && has_design && has_tasks && task_total > 0 {
        super::model::CairnStage::Ready
    } else if has_tasks {
        super::model::CairnStage::Tasks
    } else if has_design {
        super::model::CairnStage::Design
    } else {
        super::model::CairnStage::Proposal
    }
}

/// Extract a bounded single-line summary from `proposal.md`.
#[must_use]
pub fn extract_summary(proposal: &str, fallback_change_id: &str) -> String {
    let mut lines = proposal.lines().peekable();
    if lines.peek().is_some_and(|line| line.trim() == "---") {
        lines.next();
        for line in &mut lines {
            if line.trim() == "---" {
                break;
            }
        }
    }
    let mut heading_fallback: Option<String> = None;
    for raw_line in lines {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("<!--") {
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix('#') {
            let clean = heading.trim_start_matches('#').trim();
            if !clean.is_empty() && heading_fallback.is_none() {
                heading_fallback = Some(clean.to_owned());
            }
            continue;
        }
        return truncate_summary(trimmed, fallback_change_id);
    }
    heading_fallback.map_or_else(
        || fallback_change_id.to_owned(),
        |heading| truncate_summary(&heading, fallback_change_id),
    )
}

fn truncate_summary(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        return fallback.to_owned();
    }
    if cleaned.len() <= super::model::MAX_CAIRN_SUMMARY_BYTES {
        return cleaned;
    }
    let mut end = super::model::MAX_CAIRN_SUMMARY_BYTES;
    while end > 0 && !cleaned.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    cleaned.get(..end).unwrap_or(fallback).trim().to_owned()
}

/// Deterministic native scaffold template for `proposal.md`.
#[must_use]
pub fn render_native_proposal(change_id: &str, request: &str, domain: Option<&str>) -> String {
    match domain {
        Some(domain) => {
            format!("---\ndomain: {domain}\n---\n\n# Proposal: {change_id}\n\n## Why\n{request}\n")
        }
        None => format!("# Proposal: {change_id}\n\n## Why\n{request}\n"),
    }
}
