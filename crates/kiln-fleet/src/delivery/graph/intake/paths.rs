//! Deterministic, fail-closed `permitted_paths` inference and `tasks.md`
//! completion reconciliation for Cairn auto-import.

use std::collections::BTreeSet;
use std::io::Read as _;

/// Two-segment container directories whose narrow claim units are `<dir>/<name>`.
const TWO_SEGMENT_UNIT_PREFIXES: &[&str] = &[
    "crates", "pkgs", "packages", "modules", "checks", "runtime", "tools", "hosts", "services",
    "apps", "libs",
];

/// Protected VCS / Cairn metadata root segments never auto-inferred as code write scopes.
const PROTECTED_ROOT_SEGMENTS: &[&str] = &[".git", ".jj", ".pijul", ".kiln", ".cairn"];

/// Root manifest/lock files excluded from heuristic single-segment inference when
/// no `.cairn/claim-units.ncl` manifest declares them explicitly.
const HEURISTIC_EXCLUDED_ROOT_FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "flake.nix",
    "flake.lock",
    "README.md",
];

/// Wildcard / glob characters forbidden in inferred concrete `permitted_paths`.
const WILDCARD_CHARS: [char; 6] = ['*', '?', '[', ']', '{', '}'];

/// Classification of a Cairn change's `tasks.md` checklist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CairnTasksStatus {
    /// No checklist items found in `tasks.md` (or file absent).
    NoChecklist,
    /// At least one unchecked task (`- [ ]`) remains.
    Incomplete { done: u32, pending: u32 },
    /// At least one checked task (`- [x]`) and zero unchecked tasks (`- [ ]`): ready to archive.
    AllComplete { done: u32 },
}

impl CairnTasksStatus {
    /// Returns `true` when the change has `>= 1` checked task and `0` unchecked tasks.
    #[must_use]
    pub const fn is_all_complete(self) -> bool {
        matches!(self, Self::AllComplete { .. })
    }
}

/// Combined read-only checkout inspection result for one Cairn change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CairnCheckoutInspection {
    pub(crate) permitted_paths: Vec<String>,
    pub(crate) tasks_status: CairnTasksStatus,
}

/// Pure classifier inspecting a Cairn `tasks.md` document for completion.
///
/// Uses the fenced-code-block-aware checklist parser so checkboxes inside
/// example code fences do not trigger false positives or false negatives.
#[must_use]
pub fn classify_tasks_markdown(tasks_md: &str) -> CairnTasksStatus {
    let items = crate::cairn_lifecycle::parse_task_items(tasks_md);
    if items.is_empty() {
        return CairnTasksStatus::NoChecklist;
    }
    let mut done = 0u32;
    let mut pending = 0u32;
    for item in items {
        if item.done {
            done = done.saturating_add(1);
        } else {
            pending = pending.saturating_add(1);
        }
    }
    if done >= 1 && pending == 0 {
        CairnTasksStatus::AllComplete { done }
    } else {
        CairnTasksStatus::Incomplete { done, pending }
    }
}

/// Returns `true` when `tasks_md` has `>= 1` checked task (`- [x]`) and `0`
/// unchecked tasks (`- [ ]`), indicating the Cairn change is already complete
/// and ready to archive.
#[must_use]
pub fn is_cairn_tasks_ready_to_archive(tasks_md: &str) -> bool {
    classify_tasks_markdown(tasks_md).is_all_complete()
}

/// Pure fail-closed sanitizer for explicit `permitted_paths` passed into
/// auto-import work builders: rejects `.`, `..`, absolute paths, wildcards,
/// control characters, protected metadata prefixes, and overlong paths;
/// returns sorted, deduplicated paths bounded by `MAX_WORK_PATHS`.
#[must_use]
pub(crate) fn sanitize_permitted_paths(raw_paths: Vec<String>) -> Vec<String> {
    let mut unique = BTreeSet::new();
    for raw in raw_paths {
        if let Some(clean) = validate_narrow_concrete_path(&raw) {
            unique.insert(clean);
        }
    }
    unique
        .into_iter()
        .take(super::super::consts::MAX_WORK_PATHS)
        .collect()
}

/// Pure fail-closed path inference from Cairn markdown documents (`proposal.md`,
/// `tasks.md`, `design.md`) and an optional `.cairn/claim-units.ncl` manifest.
///
/// Extracts repo-relative paths referenced in inline backticks and `## Impact`
/// sections, rejects `.`, `..`, absolute paths, wildcards, metadata directories,
/// and non-existing paths (`unit_exists` returns `false`), snaps each valid
/// candidate to its narrow claim unit, and returns sorted, deduplicated units
/// bounded by `MAX_WORK_PATHS` (or `Vec::new()` fail-closed when none resolve).
#[must_use]
pub fn infer_permitted_paths_from_docs<F>(
    manifest: Option<&kiln_fleet_core::ClaimUnitManifest>,
    docs: &[&str],
    mut unit_exists: F,
) -> Vec<String>
where
    F: FnMut(&str) -> bool,
{
    let mut candidates = Vec::new();
    for doc in docs {
        if candidates.len() >= super::super::consts::MAX_CAIRN_INFER_CANDIDATES {
            break;
        }
        collect_doc_path_candidates(doc, &mut candidates);
    }

    let mut resolved = BTreeSet::new();
    for raw in candidates {
        let Some(clean_candidate) = sanitize_markdown_candidate(&raw) else {
            continue;
        };
        let Some(snapped) = snap_candidate_to_unit(manifest, &clean_candidate) else {
            continue;
        };
        let Some(valid_unit) = validate_narrow_concrete_path(&snapped) else {
            continue;
        };
        if unit_exists(&valid_unit) {
            resolved.insert(valid_unit);
        }
    }

    resolved
        .into_iter()
        .take(super::super::consts::MAX_WORK_PATHS)
        .collect()
}

/// Thin shell inferring narrow, checkout-verified `permitted_paths` for a single
/// Cairn change under `checkout/.cairn/changes/<change_id>/`.
///
/// Returns `Vec::new()` fail-closed when `checkout` or `change_id` is invalid,
/// when no valid narrow claim unit exists on disk, or when all references are
/// ambiguous/forbidden.
#[must_use]
pub fn infer_cairn_permitted_paths(checkout: &std::path::Path, change_id: &str) -> Vec<String> {
    inspect_cairn_change_checkout(checkout, change_id).permitted_paths
}

/// Thin shell reading `.cairn/claim-units.ncl` and `.cairn/changes/<change_id>/`
/// markdown artifacts (bounded, symlink-safe) to infer narrow `permitted_paths`
/// and classify `tasks.md` completion.
#[must_use]
pub(crate) fn inspect_cairn_change_checkout(
    checkout: &std::path::Path,
    change_id: &str,
) -> CairnCheckoutInspection {
    let empty = CairnCheckoutInspection {
        permitted_paths: Vec::new(),
        tasks_status: CairnTasksStatus::NoChecklist,
    };
    let Ok(valid_id) = crate::cairn_lifecycle::validate_change_id(change_id) else {
        return empty;
    };
    let Ok(root_meta) = std::fs::symlink_metadata(checkout) else {
        return empty;
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return empty;
    }

    let cairn_dir = checkout.join(".cairn");
    let Ok(cairn_meta) = std::fs::symlink_metadata(&cairn_dir) else {
        return empty;
    };
    if cairn_meta.file_type().is_symlink() || !cairn_meta.is_dir() {
        return empty;
    }
    let changes_dir = cairn_dir.join("changes");
    let Ok(changes_meta) = std::fs::symlink_metadata(&changes_dir) else {
        return empty;
    };
    if changes_meta.file_type().is_symlink() || !changes_meta.is_dir() {
        return empty;
    }

    let change_dir = changes_dir.join(&valid_id);
    let Ok(change_meta) = std::fs::symlink_metadata(&change_dir) else {
        return empty;
    };
    if change_meta.file_type().is_symlink() || !change_meta.is_dir() {
        return empty;
    }

    let manifest = read_claim_unit_manifest(checkout);
    let has_manifest_units = manifest.as_ref().is_some_and(|m| !m.units.is_empty());

    let proposal = read_bounded_non_symlink(&change_dir.join("proposal.md")).unwrap_or_default();
    let tasks = read_bounded_non_symlink(&change_dir.join("tasks.md")).unwrap_or_default();
    let design = read_bounded_non_symlink(&change_dir.join("design.md")).unwrap_or_default();

    let tasks_status = classify_tasks_markdown(&tasks);
    let docs = [proposal.as_str(), tasks.as_str(), design.as_str()];
    let permitted_paths = infer_permitted_paths_from_docs(manifest.as_ref(), &docs, |unit| {
        unit_exists_in_checkout(checkout, unit, !has_manifest_units)
    });

    CairnCheckoutInspection {
        permitted_paths,
        tasks_status,
    }
}

fn read_claim_unit_manifest(
    checkout: &std::path::Path,
) -> Option<kiln_fleet_core::ClaimUnitManifest> {
    let cairn_dir = checkout.join(".cairn");
    let cairn_meta = std::fs::symlink_metadata(&cairn_dir).ok()?;
    if cairn_meta.file_type().is_symlink() || !cairn_meta.is_dir() {
        return None;
    }
    let manifest_path = cairn_dir.join("claim-units.ncl");
    let source = read_bounded_non_symlink(&manifest_path)?;
    Some(crate::service::cmd::parse_claim_unit_manifest(&source))
}

fn read_bounded_non_symlink(path: &std::path::Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(super::super::consts::MAX_CAIRN_INFER_DOC_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > super::super::consts::MAX_CAIRN_INFER_DOC_LIMIT {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn unit_exists_in_checkout(
    checkout: &std::path::Path,
    unit: &str,
    require_directory: bool,
) -> bool {
    let mut cursor = checkout.to_path_buf();
    let mut segments = unit.split('/').peekable();
    while let Some(seg) = segments.next() {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
        cursor.push(seg);
        let Ok(meta) = std::fs::symlink_metadata(&cursor) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
        if segments.peek().is_some() {
            if !meta.is_dir() {
                return false;
            }
        } else if require_directory {
            return meta.is_dir();
        } else {
            return meta.is_dir() || meta.is_file();
        }
    }
    false
}

fn detect_fence_marker(trimmed: &str) -> Option<(u8, usize)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&byte| byte == first).count();
    (len >= 3).then_some((first, len))
}

fn is_impact_heading(trimmed: &str) -> Option<usize> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = trimmed.get(hashes..)?.trim();
    let lower = rest.to_ascii_lowercase();
    if lower == "impact"
        || lower.starts_with("impact ")
        || lower.starts_with("impact:")
        || lower.starts_with("affected ")
    {
        Some(hashes)
    } else {
        None
    }
}

fn heading_level(trimmed: &str) -> Option<usize> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = trimmed.get(hashes..)?;
    rest.starts_with(char::is_whitespace).then_some(hashes)
}

fn collect_doc_path_candidates(markdown: &str, out: &mut Vec<String>) {
    let mut active_fence: Option<(u8, usize)> = None;
    let mut impact_heading_level: Option<usize> = None;

    for line in markdown.lines() {
        if out.len() >= super::super::consts::MAX_CAIRN_INFER_CANDIDATES {
            break;
        }
        let trimmed = line.trim_start();
        if let Some((fence_byte, fence_len)) = detect_fence_marker(trimmed) {
            match active_fence {
                Some((open_byte, open_len))
                    if open_byte == fence_byte && fence_len >= open_len =>
                {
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

        if let Some(level) = is_impact_heading(trimmed) {
            impact_heading_level = Some(level);
            continue;
        }
        if let Some(level) = heading_level(trimmed)
            && impact_heading_level.is_some_and(|imp_level| level <= imp_level)
        {
            impact_heading_level = None;
        }

        collect_inline_backtick_candidates(line, out);
        if impact_heading_level.is_some() {
            collect_impact_line_candidates(line, out);
        }
    }
}

fn collect_inline_backtick_candidates(line: &str, out: &mut Vec<String>) {
    let mut parts = line.split('`');
    // Skip leading non-backtick segment.
    let _ = parts.next();
    while let Some(code_span) = parts.next() {
        if out.len() >= super::super::consts::MAX_CAIRN_INFER_CANDIDATES {
            break;
        }
        let trimmed = code_span.trim();
        if !trimmed.is_empty() && !trimmed.chars().any(char::is_whitespace) {
            out.push(trimmed.to_owned());
        }
        // Skip the plain-text segment between closing and next opening backtick.
        let _ = parts.next();
    }
}

fn collect_impact_line_candidates(line: &str, out: &mut Vec<String>) {
    collect_markdown_link_targets(line, out);
    for (idx, segment) in line.split('`').enumerate() {
        if out.len() >= super::super::consts::MAX_CAIRN_INFER_CANDIDATES {
            break;
        }
        if idx % 2 == 1 {
            continue;
        }
        for raw in segment.split(|ch: char| ch.is_whitespace() || ch == ',') {
            if out.len() >= super::super::consts::MAX_CAIRN_INFER_CANDIDATES {
                break;
            }
            if raw.contains('/') {
                out.push(raw.to_owned());
            }
        }
    }
}

fn collect_markdown_link_targets(text: &str, out: &mut Vec<String>) {
    let mut rest = text;
    while out.len() < super::super::consts::MAX_CAIRN_INFER_CANDIDATES
        && let Some(idx) = rest.find("](")
    {
        let Some(after) = rest.get(idx.saturating_add(2)..) else {
            break;
        };
        let Some(end) = after.find(')') else {
            break;
        };
        if let Some(target) = after.get(..end) {
            let trimmed = target.trim();
            if !trimmed.is_empty() && !trimmed.chars().any(char::is_whitespace) {
                out.push(trimmed.to_owned());
            }
        }
        rest = after.get(end.saturating_add(1)..).unwrap_or("");
    }
}

fn strip_line_number_suffix(mut input: &str) -> &str {
    while let Some((prefix, suffix)) = input.rsplit_once(':') {
        if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            input = prefix;
        } else {
            break;
        }
    }
    input
}

fn sanitize_markdown_candidate(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|ch: char| {
        matches!(
            ch,
            '(' | ')' | ',' | ';' | '\'' | '"' | '<' | '>' | ':'
        )
    });
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed.starts_with(['/', '\\', '~', '-', '#', '@'])
    {
        return None;
    }
    let without_anchor = trimmed.split('#').next().unwrap_or(trimmed);
    let without_lines = strip_line_number_suffix(without_anchor)
        .trim_end_matches([',', ';', ':']);
    if without_lines.is_empty()
        || without_lines.contains(':')
        || without_lines.contains('\\')
        || without_lines.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || without_lines.contains(WILDCARD_CHARS)
    {
        return None;
    }
    if without_lines == "."
        || without_lines == ".."
        || without_lines == "./"
        || without_lines == "../"
        || without_lines.ends_with("/.")
        || without_lines.ends_with("/..")
    {
        return None;
    }
    let without_sentence_dot = without_lines.strip_suffix('.').unwrap_or(without_lines);
    let without_dot_slash = without_sentence_dot
        .strip_prefix("./")
        .unwrap_or(without_sentence_dot);
    let stripped_trailing = without_dot_slash.trim_end_matches('/');
    validate_narrow_concrete_path(stripped_trailing)
}

fn validate_narrow_concrete_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > kiln_impl_core::MAX_PATH_BYTES
        || trimmed == "."
        || trimmed == ".."
        || trimmed.starts_with(['/', '\\', '~', '-'])
        || trimmed.ends_with('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || trimmed.contains(WILDCARD_CHARS)
    {
        return None;
    }
    let mut first_seg: Option<&str> = None;
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('.') {
            return None;
        }
        if first_seg.is_none() {
            first_seg = Some(seg);
        }
    }
    let root = first_seg?;
    if PROTECTED_ROOT_SEGMENTS
        .iter()
        .any(|denied| root.eq_ignore_ascii_case(denied))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn snap_candidate_to_unit(
    manifest: Option<&kiln_fleet_core::ClaimUnitManifest>,
    candidate: &str,
) -> Option<String> {
    if let Some(m) = manifest
        && !m.units.is_empty()
    {
        if m.generated
            .iter()
            .any(|pat| kiln_fleet_core::glob_matches_path(pat, candidate))
        {
            return None;
        }
        if m.shared_append
            .iter()
            .any(|pat| kiln_fleet_core::glob_matches_path(pat, candidate))
        {
            return None;
        }
        let mut best: Option<((usize, usize), String)> = None;
        for raw_pat in &m.units {
            let pat = kiln_fleet_core::normalize_repo_path(raw_pat);
            if pat.is_empty() {
                continue;
            }
            if let Some(unit) = kiln_fleet_core::match_unit_pattern(pat, candidate) {
                let pat_segs: Vec<&str> = pat.split('/').collect();
                let literal_count = pat_segs
                    .iter()
                    .filter(|seg| !seg.contains(['*', '?']))
                    .count();
                let score = (pat_segs.len(), literal_count);
                if best
                    .as_ref()
                    .is_none_or(|(best_score, _)| score > *best_score)
                {
                    best = Some((score, unit));
                }
            }
        }
        return best.map(|(_, unit)| unit);
    }

    let mut segs = candidate.split('/');
    let first = segs.next()?;
    if TWO_SEGMENT_UNIT_PREFIXES.contains(&first) {
        let second = segs.next()?;
        return Some(format!("{first}/{second}"));
    }
    if segs.next().is_some() {
        return Some(first.to_owned());
    }
    if HEURISTIC_EXCLUDED_ROOT_FILES.contains(&first) {
        return None;
    }
    Some(first.to_owned())
}
