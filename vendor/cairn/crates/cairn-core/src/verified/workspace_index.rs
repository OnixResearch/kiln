use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::verified::evidence::{blake3_hex, Blake3Hex};
use crate::verified::repo::count_tasks;
use crate::verified::traceability::traceability_id_is_valid;

pub const WORKSPACE_INDEX_SCHEMA_V1: &str = "cairn.workspace-index.v1";
pub const MAX_INDEXED_FILE_BYTES: u64 = 2 * 1024 * 1024;

const WORKSPACE_INDEX_ROOT_DOMAIN: &str = "cairn.workspace-index.root.v1";
const REQUIREMENT_HEADING_PREFIX: &str = "Requirement:";
const SCENARIO_HEADING_PREFIX: &str = "Scenario:";
const REQUIREMENT_HEADING_LEVEL: usize = 3;
const SCENARIO_HEADING_LEVEL: usize = 4;
const MARKER_PREFIX: &str = "r[";
const MARKER_SUFFIX: char = ']';
const EXTENSION_SEPARATOR: char = '+';

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexedFileKind {
    Spec,
    ChangeProposal,
    ChangeDesign,
    ChangeTasks,
    ChangeMetadata,
    ChangeSpec,
    Source,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexedFile {
    pub size_bytes: u64,
    pub blake3: Blake3Hex,
    pub kind: IndexedFileKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexedRequirement {
    pub id: String,
    pub spec_path: String,
    /// 1-based line number of the requirement marker in `spec_path`.
    pub line: u32,
    /// 0-based UTF-16 column start of the `r[id]` marker.
    pub col: u32,
    /// 0-based UTF-16 column end of the `r[id]` marker.
    pub end_col: u32,
    pub strength: String,
    pub statement: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerKind {
    Impl,
    Verify,
}

impl MarkerKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Impl => "impl",
            Self::Verify => "verify",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexedMarker {
    pub path: String,
    /// 0-based line number.
    pub line: u32,
    /// 0-based UTF-16 column start.
    pub col: u32,
    /// 0-based UTF-16 column end (exclusive).
    pub end_col: u32,
    /// 0-based UTF-8 byte column start.
    pub utf8_col: u32,
    /// 0-based UTF-8 byte column end (exclusive).
    pub utf8_end_col: u32,
    pub kind: MarkerKind,
    pub requirement_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct IndexedTaskSummary {
    pub total: usize,
    pub done: usize,
    pub in_progress: usize,
    pub todo: usize,
    pub unmarked: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexedChangeSummary {
    pub name: String,
    pub path: String,
    pub has_proposal: bool,
    pub has_design: bool,
    pub has_tasks: bool,
    pub delta_specs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_counts: Option<IndexedTaskSummary>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub referenced_requirements: Vec<String>,
    #[serde(default)]
    pub file_requirements: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceIndex {
    pub schema_version: String,
    pub root_digest_blake3: String,
    pub files: BTreeMap<String, IndexedFile>,
    pub requirements: BTreeMap<String, IndexedRequirement>,
    pub markers: Vec<IndexedMarker>,
    pub changes: BTreeMap<String, IndexedChangeSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceFileInput {
    pub path: String,
    pub size_bytes: u64,
    pub blake3: Blake3Hex,
    pub kind: IndexedFileKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceFileContent {
    pub path: String,
    pub size_bytes: u64,
    pub blake3: Blake3Hex,
    pub kind: IndexedFileKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexRefreshPlan {
    pub reused_files: Vec<String>,
    pub reparsed_files: Vec<String>,
    pub removed_files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceIndexError {
    UnsupportedSchema(String),
    CorruptedRootDigest {
        expected: String,
        actual: String,
    },
    InvalidHash {
        path: String,
        blake3: String,
    },
    InvalidPath(String),
    DuplicateInputPath(String),
    DigestMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    SizeMismatch {
        path: String,
        expected: u64,
        actual: u64,
    },
    PlanMismatch(String),
    StaleFile {
        path: String,
        reason: String,
    },
    MissingIndexedFile(String),
    UnexpectedIndexedFile(String),
    MalformedChangeMetadata {
        path: String,
        detail: String,
    },
}

impl fmt::Display for WorkspaceIndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSchema(schema) => {
                write!(f, "unsupported workspace index schema: {schema}")
            }
            Self::CorruptedRootDigest { expected, actual } => {
                write!(
                    f,
                    "workspace index root_digest_blake3 mismatch: expected {expected}, got {actual}"
                )
            }
            Self::InvalidHash { path, blake3 } => {
                write!(f, "invalid BLAKE3 digest for {path}: {blake3}")
            }
            Self::InvalidPath(path) => write!(f, "invalid relative workspace path: {path}"),
            Self::DuplicateInputPath(path) => {
                write!(f, "duplicate workspace file input: {path}")
            }
            Self::DigestMismatch {
                path,
                expected,
                actual,
            } => write!(
                f,
                "content digest mismatch for {path}: expected {expected}, got {actual}"
            ),
            Self::SizeMismatch {
                path,
                expected,
                actual,
            } => write!(
                f,
                "content size mismatch for {path}: expected {expected} bytes, got {actual}"
            ),
            Self::PlanMismatch(msg) => write!(f, "index refresh plan mismatch: {msg}"),
            Self::StaleFile { path, reason } => write!(f, "stale indexed file {path}: {reason}"),
            Self::MissingIndexedFile(path) => {
                write!(f, "workspace file missing from index: {path}")
            }
            Self::UnexpectedIndexedFile(path) => {
                write!(f, "indexed file missing from workspace: {path}")
            }
            Self::MalformedChangeMetadata { path, detail } => {
                write!(f, "malformed change metadata {path}: {detail}")
            }
        }
    }
}

impl std::error::Error for WorkspaceIndexError {}

/// Classify a workspace-relative path into its Cairn index file kind.
#[must_use]
pub fn classify_workspace_path(rel_path: &str) -> IndexedFileKind {
    if let Some(rest) = rel_path.strip_prefix(".cairn/specs/") {
        if rest == "spec.md" || rest.ends_with("/spec.md") {
            return IndexedFileKind::Spec;
        }
        return IndexedFileKind::Other;
    }
    if let Some(rest) = rel_path.strip_prefix(".cairn/changes/") {
        if let Some((_change, inner)) = rest.split_once('/') {
            return match inner {
                "proposal.md" => IndexedFileKind::ChangeProposal,
                "design.md" => IndexedFileKind::ChangeDesign,
                "tasks.md" => IndexedFileKind::ChangeTasks,
                "metadata.json" => IndexedFileKind::ChangeMetadata,
                other if other.starts_with("specs/") && other.ends_with(".md") => {
                    IndexedFileKind::ChangeSpec
                }
                _ => IndexedFileKind::Other,
            };
        }
        return IndexedFileKind::Other;
    }
    if rel_path.starts_with(".cairn/") {
        return IndexedFileKind::Other;
    }
    IndexedFileKind::Source
}

/// Compute the deterministic, domain-separated BLAKE3 root digest of an index.
#[must_use]
pub fn compute_root_digest(index: &WorkspaceIndex) -> String {
    #[derive(Serialize)]
    struct RootDigestMaterial<'a> {
        schema_version: &'a str,
        files: &'a BTreeMap<String, IndexedFile>,
        requirements: &'a BTreeMap<String, IndexedRequirement>,
        markers: &'a [IndexedMarker],
        changes: &'a BTreeMap<String, IndexedChangeSummary>,
    }

    let material = RootDigestMaterial {
        schema_version: &index.schema_version,
        files: &index.files,
        requirements: &index.requirements,
        markers: &index.markers,
        changes: &index.changes,
    };
    let encoded = serde_json::to_vec(&material).unwrap_or_default();
    let mut hasher = blake3::Hasher::new();
    hasher.update(WORKSPACE_INDEX_ROOT_DOMAIN.as_bytes());
    hasher.update(&[0u8]);
    hasher.update(&encoded);
    hasher.finalize().to_hex().to_string()
}

/// Validate structural and cryptographic integrity of a `WorkspaceIndex`.
pub fn validate_index_integrity(index: &WorkspaceIndex) -> Result<(), WorkspaceIndexError> {
    if index.schema_version != WORKSPACE_INDEX_SCHEMA_V1 {
        return Err(WorkspaceIndexError::UnsupportedSchema(
            index.schema_version.clone(),
        ));
    }
    if !is_valid_blake3_hex(&index.root_digest_blake3) {
        return Err(WorkspaceIndexError::InvalidHash {
            path: "<root_digest_blake3>".to_string(),
            blake3: index.root_digest_blake3.clone(),
        });
    }
    for (path, file) in &index.files {
        validate_safe_relative_path(path)?;
        if !is_valid_blake3_hex(&file.blake3) {
            return Err(WorkspaceIndexError::InvalidHash {
                path: path.clone(),
                blake3: file.blake3.to_string(),
            });
        }
    }
    for (id, req) in &index.requirements {
        validate_safe_relative_path(&req.spec_path)?;
        if id != &req.id {
            return Err(WorkspaceIndexError::PlanMismatch(format!(
                "requirement key {id} disagrees with id {}",
                req.id
            )));
        }
        if !index.files.contains_key(&req.spec_path) {
            return Err(WorkspaceIndexError::UnexpectedIndexedFile(
                req.spec_path.clone(),
            ));
        }
    }
    for marker in &index.markers {
        validate_safe_relative_path(&marker.path)?;
        if !index.files.contains_key(&marker.path) {
            return Err(WorkspaceIndexError::UnexpectedIndexedFile(
                marker.path.clone(),
            ));
        }
    }
    let expected = compute_root_digest(index);
    if index.root_digest_blake3 != expected {
        return Err(WorkspaceIndexError::CorruptedRootDigest {
            expected,
            actual: index.root_digest_blake3.clone(),
        });
    }
    Ok(())
}

/// Plan an incremental index refresh given an optional prior `WorkspaceIndex`
/// and the current workspace file metadata/BLAKE3 digests.
pub fn plan_index_refresh(
    prior: Option<&WorkspaceIndex>,
    current_files: &[WorkspaceFileInput],
) -> Result<IndexRefreshPlan, WorkspaceIndexError> {
    let current_map = build_validated_input_map(current_files)?;
    if let Some(prior_index) = prior {
        validate_index_integrity(prior_index)?;
    }

    let mut reused_files = Vec::new();
    let mut reparsed_files = Vec::new();
    let mut removed_files = Vec::new();

    for (path, input) in &current_map {
        let can_reuse = prior
            .and_then(|idx| idx.files.get(path))
            .is_some_and(|prev| {
                prev.blake3 == input.blake3
                    && prev.size_bytes == input.size_bytes
                    && prev.kind == input.kind
            });
        if can_reuse {
            reused_files.push(path.clone());
        } else {
            reparsed_files.push(path.clone());
        }
    }

    if let Some(prior_index) = prior {
        for path in prior_index.files.keys() {
            if !current_map.contains_key(path) {
                removed_files.push(path.clone());
            }
        }
    }

    Ok(IndexRefreshPlan {
        reused_files,
        reparsed_files,
        removed_files,
    })
}

/// Apply an `IndexRefreshPlan` with full contents of all reparsed files.
/// Reuses parsed requirements/markers/change summaries for unchanged files and
/// fails closed if any file digest, size, or prior index integrity disagrees.
pub fn apply_index_updates(
    prior: Option<&WorkspaceIndex>,
    plan: &IndexRefreshPlan,
    reparsed_contents: &[WorkspaceFileContent],
) -> Result<WorkspaceIndex, WorkspaceIndexError> {
    if let Some(prior_index) = prior {
        validate_index_integrity(prior_index)?;
    } else if !plan.reused_files.is_empty() || !plan.removed_files.is_empty() {
        return Err(WorkspaceIndexError::PlanMismatch(
            "cannot reuse or remove files without a prior index".to_string(),
        ));
    }

    let reparsed_map = validate_reparsed_contents(plan, reparsed_contents)?;
    let reused_set: BTreeSet<&str> = plan.reused_files.iter().map(String::as_str).collect();
    let removed_set: BTreeSet<&str> = plan.removed_files.iter().map(String::as_str).collect();

    if let Some(prior_index) = prior {
        for path in &reused_set {
            if !prior_index.files.contains_key(*path) {
                return Err(WorkspaceIndexError::PlanMismatch(format!(
                    "reused file {path} missing from prior index"
                )));
            }
        }
    }

    let mut files = BTreeMap::new();
    let mut requirements = BTreeMap::new();
    let mut markers = Vec::new();
    let mut changes = BTreeMap::new();

    if let Some(prior_index) = prior {
        for path in &plan.reused_files {
            if let Some(file) = prior_index.files.get(path) {
                files.insert(path.clone(), file.clone());
            }
        }
        for (id, req) in &prior_index.requirements {
            if reused_set.contains(req.spec_path.as_str()) {
                requirements.insert(id.clone(), req.clone());
            }
        }
        for marker in &prior_index.markers {
            if reused_set.contains(marker.path.as_str()) {
                markers.push(marker.clone());
            }
        }
        for (name, summary) in &prior_index.changes {
            changes.insert(name.clone(), summary.clone());
        }
    }

    for removed in &removed_set {
        apply_removed_change_file(removed, &mut changes);
    }

    for (path, content) in reparsed_map {
        files.insert(
            path.clone(),
            IndexedFile {
                size_bytes: content.size_bytes,
                blake3: content.blake3.clone(),
                kind: content.kind,
            },
        );
        match content.kind {
            IndexedFileKind::Spec => {
                for req in extract_spec_requirements(path.as_str(), &content.text) {
                    requirements.insert(req.id.clone(), req);
                }
            }
            IndexedFileKind::ChangeProposal
            | IndexedFileKind::ChangeDesign
            | IndexedFileKind::ChangeTasks
            | IndexedFileKind::ChangeMetadata
            | IndexedFileKind::ChangeSpec => {
                apply_reparsed_change_file(content, &mut changes)?;
                markers.extend(extract_code_markers(path.as_str(), &content.text));
            }
            IndexedFileKind::Source | IndexedFileKind::Other => {
                markers.extend(extract_code_markers(path.as_str(), &content.text));
            }
        }
    }

    for summary in changes.values_mut() {
        recompute_change_referenced_requirements(summary);
    }

    markers.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then(a.line.cmp(&b.line))
            .then(a.col.cmp(&b.col))
            .then(a.kind.cmp(&b.kind))
            .then(a.requirement_id.cmp(&b.requirement_id))
    });

    let mut index = WorkspaceIndex {
        schema_version: WORKSPACE_INDEX_SCHEMA_V1.to_string(),
        root_digest_blake3: String::new(),
        files,
        requirements,
        markers,
        changes,
    };
    index.root_digest_blake3 = compute_root_digest(&index);
    Ok(index)
}

/// Verify that a persisted `WorkspaceIndex` is uncorrupted and matches the
/// current workspace file digests 1-to-1. Fails closed on any mismatch.
pub fn verify_index_freshness(
    index: &WorkspaceIndex,
    current_files: &[WorkspaceFileInput],
) -> Result<(), WorkspaceIndexError> {
    validate_index_integrity(index)?;
    let current_map = build_validated_input_map(current_files)?;

    for (path, current) in &current_map {
        let Some(indexed) = index.files.get(path) else {
            return Err(WorkspaceIndexError::MissingIndexedFile(path.clone()));
        };
        if indexed.blake3 != current.blake3 {
            return Err(WorkspaceIndexError::StaleFile {
                path: path.clone(),
                reason: format!(
                    "blake3 changed from {} to {}",
                    indexed.blake3, current.blake3
                ),
            });
        }
        if indexed.size_bytes != current.size_bytes {
            return Err(WorkspaceIndexError::StaleFile {
                path: path.clone(),
                reason: format!(
                    "size_bytes changed from {} to {}",
                    indexed.size_bytes, current.size_bytes
                ),
            });
        }
        if indexed.kind != current.kind {
            return Err(WorkspaceIndexError::StaleFile {
                path: path.clone(),
                reason: "file kind changed".to_string(),
            });
        }
    }

    for path in index.files.keys() {
        if !current_map.contains_key(path) {
            return Err(WorkspaceIndexError::UnexpectedIndexedFile(path.clone()));
        }
    }

    Ok(())
}

/// Extract requirement and scenario definitions (`r[<id>] ...`) from a spec markdown document.
#[must_use]
pub fn extract_spec_requirements(spec_path: &str, markdown: &str) -> Vec<IndexedRequirement> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut results = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut fenced = false;
    let mut in_comment = false;

    let mut heading_indices = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if is_fence_boundary(line) && !in_comment {
            fenced = !fenced;
            continue;
        }
        let visible = strip_html_comments(line, &mut in_comment);
        if fenced || visible.trim().is_empty() {
            continue;
        }
        if let Some((level, text)) = parse_markdown_heading(visible.trim_end()) {
            heading_indices.push((idx, level, text.to_string()));
        }
    }

    let mut covered_lines = BTreeSet::new();
    for (pos, (line_idx, level, heading_text)) in heading_indices.iter().enumerate() {
        let is_req = *level == REQUIREMENT_HEADING_LEVEL
            && heading_text.starts_with(REQUIREMENT_HEADING_PREFIX);
        let is_scen =
            *level == SCENARIO_HEADING_LEVEL && heading_text.starts_with(SCENARIO_HEADING_PREFIX);
        if !is_req && !is_scen {
            continue;
        }
        let next_boundary = heading_indices
            .iter()
            .skip(pos + 1)
            .find(|(_, next_lvl, _)| *next_lvl <= SCENARIO_HEADING_LEVEL)
            .map_or(lines.len(), |(idx, _, _)| *idx);

        for covered in *line_idx..next_boundary {
            covered_lines.insert(covered);
        }

        if let Some(req) =
            extract_heading_block_requirement(spec_path, &lines, *line_idx, next_boundary, is_scen)
        {
            if seen_ids.insert(req.id.clone()) {
                results.push(req);
            }
        }
    }

    // Fallback for bare `r[<id>] ...` lines outside formal `### Requirement:` / `#### Scenario:` blocks
    fenced = false;
    in_comment = false;
    for (line_idx, line) in lines.iter().enumerate() {
        if is_fence_boundary(line) && !in_comment {
            fenced = !fenced;
            continue;
        }
        let visible = strip_html_comments(line, &mut in_comment);
        if fenced || covered_lines.contains(&line_idx) {
            continue;
        }
        let trimmed = visible.trim_start();
        if let Some((id, col, end_col, after_marker)) = parse_leading_bare_marker(line, trimmed) {
            if seen_ids.insert(id.clone()) {
                let statement = if after_marker.is_empty() {
                    id.clone()
                } else {
                    after_marker.to_string()
                };
                let strength = detect_strength(&statement)
                    .unwrap_or("REQUIREMENT")
                    .to_string();
                results.push(IndexedRequirement {
                    id,
                    spec_path: spec_path.to_string(),
                    line: u32::try_from(line_idx + 1).unwrap_or(u32::MAX),
                    col,
                    end_col,
                    strength,
                    statement,
                });
            }
        }
    }

    results
}

fn extract_heading_block_requirement(
    spec_path: &str,
    lines: &[&str],
    heading_idx: usize,
    body_end: usize,
    is_scenario: bool,
) -> Option<IndexedRequirement> {
    let mut marker_match: Option<(String, usize, u32, u32)> = None;
    let mut body_parts = Vec::new();
    let mut fenced = false;
    let mut in_comment = false;

    if let Some((id, col, end_col)) = find_bare_marker_outside_backticks(lines[heading_idx]) {
        marker_match = Some((id, heading_idx, col, end_col));
    }

    for (offset, raw_line) in lines[heading_idx + 1..body_end].iter().enumerate() {
        let line_idx = heading_idx + 1 + offset;
        if is_fence_boundary(raw_line) && !in_comment {
            fenced = !fenced;
            continue;
        }
        let visible = strip_html_comments(raw_line, &mut in_comment);
        if fenced {
            continue;
        }
        if marker_match.is_none() {
            if let Some((id, col, end_col)) = find_bare_marker_outside_backticks(&visible) {
                marker_match = Some((id, line_idx, col, end_col));
            }
        }
        let cleaned = strip_leading_bare_marker(visible.trim());
        if !cleaned.is_empty() {
            body_parts.push(cleaned);
        }
    }

    let (id, marker_line_idx, col, end_col) = marker_match?;
    let statement = if body_parts.is_empty() {
        lines[heading_idx].trim().to_string()
    } else {
        body_parts.join("\n")
    };
    let strength = detect_strength(&statement)
        .unwrap_or(if is_scenario {
            "SCENARIO"
        } else {
            "REQUIREMENT"
        })
        .to_string();

    Some(IndexedRequirement {
        id,
        spec_path: spec_path.to_string(),
        line: u32::try_from(marker_line_idx + 1).unwrap_or(u32::MAX),
        col,
        end_col,
        strength,
        statement,
    })
}

/// Extract all `r[impl <id>]` and `r[verify <id>]` markers from source text with
/// exact 0-based line numbers and UTF-16/UTF-8 column spans.
#[must_use]
pub fn extract_code_markers(path: &str, text: &str) -> Vec<IndexedMarker> {
    let mut markers = Vec::new();
    for (line_idx, line) in text.lines().enumerate() {
        let mut cursor = 0usize;
        while let Some(offset) = line[cursor..].find(MARKER_PREFIX) {
            let raw_start = cursor + offset;
            let body_start = raw_start + MARKER_PREFIX.len();
            if !has_marker_word_boundary(line, raw_start) {
                cursor = body_start;
                continue;
            }
            let Some(end_offset) = line[body_start..].find(MARKER_SUFFIX) else {
                break;
            };
            let body_end = body_start + end_offset;
            let raw_end = body_end + MARKER_SUFFIX.len_utf8();
            let body = &line[body_start..body_end];
            if let Some((kind, requirement_id)) = parse_code_marker_body(body) {
                let col = utf16_offset(line, raw_start);
                let end_col = utf16_offset(line, raw_end);
                markers.push(IndexedMarker {
                    path: path.to_string(),
                    line: u32::try_from(line_idx).unwrap_or(u32::MAX),
                    col,
                    end_col,
                    utf8_col: u32::try_from(raw_start).unwrap_or(u32::MAX),
                    utf8_end_col: u32::try_from(raw_end).unwrap_or(u32::MAX),
                    kind,
                    requirement_id,
                });
            }
            cursor = raw_end;
        }
    }
    markers
}

pub(crate) fn has_marker_word_boundary(line: &str, start_byte: usize) -> bool {
    if start_byte == 0 {
        return true;
    }
    let Some(prev) = line[..start_byte].chars().next_back() else {
        return true;
    };
    !(prev.is_ascii_alphanumeric() || prev == '_')
}

pub(crate) fn utf16_offset(line: &str, byte_offset: usize) -> u32 {
    u32::try_from(line[..byte_offset].encode_utf16().count()).unwrap_or(u32::MAX)
}

fn parse_code_marker_body(body: &str) -> Option<(MarkerKind, String)> {
    let mut parts = body.split_whitespace();
    let verb = parts.next()?;
    let raw_id = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let kind = match verb {
        "impl" => MarkerKind::Impl,
        "verify" => MarkerKind::Verify,
        _ => return None,
    };
    let req_id = raw_id.split(EXTENSION_SEPARATOR).next().unwrap_or(raw_id);
    if req_id == "..." || !traceability_id_is_valid(req_id) {
        return None;
    }
    Some((kind, req_id.to_string()))
}

fn find_bare_marker_outside_backticks(line: &str) -> Option<(String, u32, u32)> {
    let mut in_backticks = false;
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            in_backticks = !in_backticks;
            i += 1;
            continue;
        }
        if !in_backticks
            && line[i..].starts_with(MARKER_PREFIX)
            && has_marker_word_boundary(line, i)
        {
            let body_start = i + MARKER_PREFIX.len();
            if let Some(end_offset) = line[body_start..].find(MARKER_SUFFIX) {
                let body_end = body_start + end_offset;
                let raw_end = body_end + MARKER_SUFFIX.len_utf8();
                let body = line[body_start..body_end].trim();
                let mut parts = body.split_whitespace();
                if let (Some(token), None) = (parts.next(), parts.next()) {
                    let id = token.split(EXTENSION_SEPARATOR).next().unwrap_or(token);
                    if id != "..." && traceability_id_is_valid(id) {
                        return Some((
                            id.to_string(),
                            utf16_offset(line, i),
                            utf16_offset(line, raw_end),
                        ));
                    }
                }
                i = raw_end;
                continue;
            }
        }
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

fn parse_leading_bare_marker<'a>(
    full_line: &'a str,
    trimmed: &'a str,
) -> Option<(String, u32, u32, &'a str)> {
    let rest = trimmed.strip_prefix(MARKER_PREFIX)?;
    let end = rest.find(MARKER_SUFFIX)?;
    let body = rest[..end].trim();
    if body.contains(char::is_whitespace) {
        return None;
    }
    let id = body.split(EXTENSION_SEPARATOR).next().unwrap_or(body);
    if id == "..." || !traceability_id_is_valid(id) {
        return None;
    }
    let raw_start = full_line.len() - trimmed.len();
    let raw_end = raw_start + MARKER_PREFIX.len() + end + MARKER_SUFFIX.len_utf8();
    let after = rest[end + MARKER_SUFFIX.len_utf8()..].trim();
    Some((
        id.to_string(),
        utf16_offset(full_line, raw_start),
        utf16_offset(full_line, raw_end),
        after,
    ))
}

fn strip_leading_bare_marker(trimmed: &str) -> String {
    if let Some(rest) = trimmed.strip_prefix(MARKER_PREFIX) {
        if let Some(end) = rest.find(MARKER_SUFFIX) {
            let body = rest[..end].trim();
            if !body.contains(char::is_whitespace) && traceability_id_is_valid(body) {
                return rest[end + MARKER_SUFFIX.len_utf8()..].trim().to_string();
            }
        }
    }
    trimmed.to_string()
}

fn detect_strength(text: &str) -> Option<&'static str> {
    let upper = text.to_ascii_uppercase();
    if let Some(phrase) = ["MUST NOT", "SHALL NOT", "SHOULD NOT"]
        .into_iter()
        .find(|phrase| contains_word_sequence(&upper, phrase))
    {
        return Some(phrase);
    }
    ["MUST", "SHALL", "SHOULD", "MAY"]
        .into_iter()
        .find(|word| contains_word(&upper, word))
}

fn contains_word(text: &str, needle: &str) -> bool {
    text.split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|word| word == needle)
}

fn contains_word_sequence(text: &str, phrase: &str) -> bool {
    let words: Vec<&str> = text
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let target: Vec<&str> = phrase.split_whitespace().collect();
    !target.is_empty() && words.windows(target.len()).any(|w| w == target.as_slice())
}

fn parse_markdown_heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let level = trimmed.bytes().take_while(|b| *b == b'#').count();
    if level == 0 || !trimmed[level..].starts_with(' ') {
        return None;
    }
    Some((level, trimmed[level..].trim()))
}

fn is_fence_boundary(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

fn strip_html_comments(line: &str, in_comment: &mut bool) -> String {
    let mut output = String::new();
    let mut rest = line;
    loop {
        if *in_comment {
            let Some(end) = rest.find("-->") else {
                return output;
            };
            *in_comment = false;
            rest = &rest[end + "-->".len()..];
            continue;
        }
        let Some(start) = rest.find("<!--") else {
            output.push_str(rest);
            return output;
        };
        output.push_str(&rest[..start]);
        *in_comment = true;
        rest = &rest[start + "<!--".len()..];
    }
}

fn change_name_and_subpath(rel_path: &str) -> Option<(&str, &str)> {
    let rest = rel_path.strip_prefix(".cairn/changes/")?;
    rest.split_once('/')
}

fn apply_removed_change_file(rel_path: &str, changes: &mut BTreeMap<String, IndexedChangeSummary>) {
    let Some((name, inner)) = change_name_and_subpath(rel_path) else {
        return;
    };
    let Some(summary) = changes.get_mut(name) else {
        return;
    };
    summary.file_requirements.remove(rel_path);
    match inner {
        "proposal.md" => summary.has_proposal = false,
        "design.md" => summary.has_design = false,
        "tasks.md" => {
            summary.has_tasks = false;
            summary.task_counts = None;
        }
        "metadata.json" => summary.depends_on.clear(),
        other if other.starts_with("specs/") && other.ends_with(".md") => {
            let spec_id = delta_spec_id(other);
            summary.delta_specs.retain(|s| s != &spec_id);
        }
        _ => {}
    }
    let is_empty = !summary.has_proposal
        && !summary.has_design
        && !summary.has_tasks
        && summary.delta_specs.is_empty()
        && summary.depends_on.is_empty()
        && summary.file_requirements.is_empty();
    if is_empty {
        changes.remove(name);
    }
}

fn apply_reparsed_change_file(
    content: &WorkspaceFileContent,
    changes: &mut BTreeMap<String, IndexedChangeSummary>,
) -> Result<(), WorkspaceIndexError> {
    let Some((name, inner)) = change_name_and_subpath(&content.path) else {
        return Ok(());
    };
    let summary = changes
        .entry(name.to_string())
        .or_insert_with(|| IndexedChangeSummary {
            name: name.to_string(),
            path: format!(".cairn/changes/{name}"),
            has_proposal: false,
            has_design: false,
            has_tasks: false,
            delta_specs: Vec::new(),
            task_counts: None,
            depends_on: Vec::new(),
            referenced_requirements: Vec::new(),
            file_requirements: BTreeMap::new(),
        });

    match inner {
        "proposal.md" => summary.has_proposal = true,
        "design.md" => summary.has_design = true,
        "tasks.md" => {
            summary.has_tasks = true;
            let counts = count_tasks(&content.text);
            summary.task_counts = Some(IndexedTaskSummary {
                total: counts.total,
                done: counts.done,
                in_progress: counts.in_progress,
                todo: counts.todo,
                unmarked: counts.unmarked,
            });
            summary.file_requirements.insert(
                content.path.clone(),
                extract_change_requirement_refs(&content.text),
            );
        }
        "metadata.json" => {
            let parsed: serde_json::Value = serde_json::from_str(&content.text).map_err(|err| {
                WorkspaceIndexError::MalformedChangeMetadata {
                    path: content.path.clone(),
                    detail: err.to_string(),
                }
            })?;
            let mut deps = Vec::new();
            if let Some(arr) = parsed.get("depends_on").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(dep) = item.as_str() {
                        deps.push(dep.to_string());
                    }
                }
            }
            deps.sort();
            deps.dedup();
            summary.depends_on = deps;
        }
        other if other.starts_with("specs/") && other.ends_with(".md") => {
            let spec_id = delta_spec_id(other);
            if !summary.delta_specs.contains(&spec_id) {
                summary.delta_specs.push(spec_id);
                summary.delta_specs.sort();
            }
            summary.file_requirements.insert(
                content.path.clone(),
                extract_change_requirement_refs(&content.text),
            );
        }
        _ => {}
    }
    Ok(())
}

fn delta_spec_id(inner: &str) -> String {
    let trimmed = inner.strip_prefix("specs/").unwrap_or(inner);
    trimmed
        .strip_suffix("/spec.md")
        .or_else(|| trimmed.strip_suffix(".md"))
        .unwrap_or(trimmed)
        .to_string()
}

fn extract_change_requirement_refs(markdown: &str) -> Vec<String> {
    let mut refs = BTreeSet::new();
    for line in markdown.lines() {
        let mut cursor = 0usize;
        while let Some(offset) = line[cursor..].find(MARKER_PREFIX) {
            let raw_start = cursor + offset;
            let body_start = raw_start + MARKER_PREFIX.len();
            if !has_marker_word_boundary(line, raw_start) {
                cursor = body_start;
                continue;
            }
            let Some(end_offset) = line[body_start..].find(MARKER_SUFFIX) else {
                break;
            };
            let body_end = body_start + end_offset;
            let body = line[body_start..body_end].trim();
            let parts: Vec<&str> = body.split_whitespace().collect();
            let raw_id = match parts.as_slice() {
                [single] => Some(*single),
                [_verb, id] => Some(*id),
                _ => None,
            };
            if let Some(raw_id) = raw_id {
                let id = raw_id.split(EXTENSION_SEPARATOR).next().unwrap_or(raw_id);
                if id != "..." && traceability_id_is_valid(id) {
                    refs.insert(id.to_string());
                }
            }
            cursor = body_end + MARKER_SUFFIX.len_utf8();
        }
    }
    refs.into_iter().collect()
}

fn recompute_change_referenced_requirements(summary: &mut IndexedChangeSummary) {
    let mut combined = BTreeSet::new();
    for refs in summary.file_requirements.values() {
        combined.extend(refs.iter().cloned());
    }
    summary.referenced_requirements = combined.into_iter().collect();
}

fn build_validated_input_map(
    inputs: &[WorkspaceFileInput],
) -> Result<BTreeMap<String, &WorkspaceFileInput>, WorkspaceIndexError> {
    let mut map = BTreeMap::new();
    for input in inputs {
        validate_safe_relative_path(&input.path)?;
        if !is_valid_blake3_hex(&input.blake3) {
            return Err(WorkspaceIndexError::InvalidHash {
                path: input.path.clone(),
                blake3: input.blake3.to_string(),
            });
        }
        if map.insert(input.path.clone(), input).is_some() {
            return Err(WorkspaceIndexError::DuplicateInputPath(input.path.clone()));
        }
    }
    Ok(map)
}

fn validate_reparsed_contents<'a>(
    plan: &IndexRefreshPlan,
    contents: &'a [WorkspaceFileContent],
) -> Result<BTreeMap<String, &'a WorkspaceFileContent>, WorkspaceIndexError> {
    let mut map = BTreeMap::new();
    for content in contents {
        validate_safe_relative_path(&content.path)?;
        if !is_valid_blake3_hex(&content.blake3) {
            return Err(WorkspaceIndexError::InvalidHash {
                path: content.path.clone(),
                blake3: content.blake3.to_string(),
            });
        }
        let actual_size = content.text.len() as u64;
        if actual_size != content.size_bytes {
            return Err(WorkspaceIndexError::SizeMismatch {
                path: content.path.clone(),
                expected: content.size_bytes,
                actual: actual_size,
            });
        }
        let actual_hash = blake3_hex(content.text.as_bytes());
        if actual_hash != content.blake3 {
            return Err(WorkspaceIndexError::DigestMismatch {
                path: content.path.clone(),
                expected: content.blake3.to_string(),
                actual: actual_hash,
            });
        }
        if map.insert(content.path.clone(), content).is_some() {
            return Err(WorkspaceIndexError::DuplicateInputPath(
                content.path.clone(),
            ));
        }
    }

    let expected: BTreeSet<&str> = plan.reparsed_files.iter().map(String::as_str).collect();
    let actual: BTreeSet<&str> = map.keys().map(String::as_str).collect();
    if expected != actual {
        return Err(WorkspaceIndexError::PlanMismatch(
            "reparsed_contents set does not match plan.reparsed_files".to_string(),
        ));
    }
    Ok(map)
}

pub(crate) fn validate_safe_relative_path(path: &str) -> Result<(), WorkspaceIndexError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\0')
        || path.contains('\\')
        || path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(WorkspaceIndexError::InvalidPath(path.to_string()));
    }
    Ok(())
}

fn is_valid_blake3_hex(value: &str) -> bool {
    content_identity_core::is_blake3_hex(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_content(path: &str, text: &str) -> WorkspaceFileContent {
        WorkspaceFileContent {
            path: path.to_string(),
            size_bytes: text.len() as u64,
            blake3: Blake3Hex::from_bytes(text.as_bytes()),
            kind: classify_workspace_path(path),
            text: text.to_string(),
        }
    }

    fn to_input(c: &WorkspaceFileContent) -> WorkspaceFileInput {
        WorkspaceFileInput {
            path: c.path.clone(),
            size_bytes: c.size_bytes,
            blake3: c.blake3.clone(),
            kind: c.kind,
        }
    }

    #[test]
    fn incremental_build_reuses_unchanged_files_and_detects_changes() {
        let spec_text = "# Demo\n\n## Requirements\n\n### Requirement: Alpha\nr[demo.alpha] The system MUST work.\n\n#### Scenario: Ok\nr[demo.alpha.ok]\n- GIVEN input\n- WHEN run\n- THEN ok\n";
        let src_text = concat!(
            "// r[im",
            "pl demo.alpha]\nfn alpha() {}\n// r[ver",
            "ify demo.alpha.ok]\nfn test_alpha() {}\n"
        );
        let tasks_text =
            "- [x] [serial] Implement r[demo.alpha]\n- [ ] [parallel] Verify r[demo.alpha.ok]\n";

        let contents = vec![
            make_content(".cairn/specs/demo/spec.md", spec_text),
            make_content("src/lib.rs", src_text),
            make_content(".cairn/changes/feat/tasks.md", tasks_text),
        ];
        let inputs: Vec<_> = contents.iter().map(to_input).collect();
        let plan1 = plan_index_refresh(None, &inputs).unwrap();
        assert!(plan1.reused_files.is_empty());
        assert_eq!(plan1.reparsed_files.len(), 3);

        let idx1 = apply_index_updates(None, &plan1, &contents).unwrap();
        assert_eq!(idx1.schema_version, WORKSPACE_INDEX_SCHEMA_V1);
        assert!(idx1.requirements.contains_key("demo.alpha"));
        assert!(idx1.requirements.contains_key("demo.alpha.ok"));
        assert_eq!(idx1.requirements["demo.alpha"].strength, "MUST");
        assert_eq!(idx1.requirements["demo.alpha"].line, 6);
        assert_eq!(idx1.markers.len(), 2);
        assert_eq!(idx1.changes["feat"].task_counts.as_ref().unwrap().done, 1);
        assert_eq!(idx1.changes["feat"].task_counts.as_ref().unwrap().todo, 1);
        verify_index_freshness(&idx1, &inputs).unwrap();

        // Modify only src/lib.rs; spec and tasks should be reused.
        let src_text_v2 = concat!(
            "// r[im",
            "pl demo.alpha]\nfn alpha() { let pair = [1, 2]; let _ = pair[0]; }\n"
        );
        let c_src_v2 = make_content("src/lib.rs", src_text_v2);
        let inputs_v2 = vec![to_input(&contents[0]), to_input(&c_src_v2)];
        let plan2 = plan_index_refresh(Some(&idx1), &inputs_v2).unwrap();
        assert_eq!(plan2.reused_files, vec![".cairn/specs/demo/spec.md"]);
        assert_eq!(plan2.reparsed_files, vec!["src/lib.rs"]);
        assert_eq!(plan2.removed_files, vec![".cairn/changes/feat/tasks.md"]);

        let idx2 = apply_index_updates(Some(&idx1), &plan2, &[c_src_v2]).unwrap();
        assert_eq!(idx2.markers.len(), 1);
        assert!(!idx2.changes.contains_key("feat"));
        assert!(verify_index_freshness(&idx2, &inputs).is_err());
        verify_index_freshness(&idx2, &inputs_v2).unwrap();
    }

    #[test]
    fn fails_closed_on_corrupted_digest_or_schema_or_content_mismatch() {
        let spec = make_content(".cairn/specs/demo/spec.md", "r[demo.req] MUST hold.\n");
        let input = to_input(&spec);
        let plan = plan_index_refresh(None, std::slice::from_ref(&input)).unwrap();
        let mut idx = apply_index_updates(None, &plan, std::slice::from_ref(&spec)).unwrap();

        // Tamper requirement statement without updating root_digest_blake3
        let mut tampered_req = idx.clone();
        tampered_req
            .requirements
            .get_mut("demo.req")
            .unwrap()
            .statement = "tampered".to_string();
        assert!(matches!(
            verify_index_freshness(&tampered_req, std::slice::from_ref(&input)),
            Err(WorkspaceIndexError::CorruptedRootDigest { .. })
        ));
        assert!(matches!(
            plan_index_refresh(Some(&tampered_req), std::slice::from_ref(&input)),
            Err(WorkspaceIndexError::CorruptedRootDigest { .. })
        ));

        // Tamper schema
        idx.schema_version = "cairn.workspace-index.v999".to_string();
        assert!(matches!(
            verify_index_freshness(&idx, std::slice::from_ref(&input)),
            Err(WorkspaceIndexError::UnsupportedSchema(_))
        ));

        // Digest mismatch on WorkspaceFileContent
        let mut bad_content = spec;
        bad_content.text.push('x');
        assert!(matches!(
            apply_index_updates(None, &plan, &[bad_content]),
            Err(WorkspaceIndexError::SizeMismatch { .. })
        ));
    }

    #[test]
    fn extracts_utf16_and_utf8_marker_spans_accurately_with_multibyte_prefix() {
        // "é" is 2 UTF-8 bytes, 1 UTF-16 code unit; "🦀" is 4 UTF-8 bytes, 2 UTF-16 code units.
        let line = concat!("// é 🦀 r[im", "pl demo.unicode]");
        let markers = extract_code_markers("src/uni.rs", line);
        assert_eq!(markers.len(), 1);
        let m = &markers[0];
        assert_eq!(m.line, 0);
        assert_eq!(m.utf8_col, 11); // "// " (3) + "é" (2) + " " (1) + "🦀" (4) + " " (1) = 11
        assert_eq!(m.col, 8); // "// " (3) + "é" (1) + " " (1) + "🦀" (2) + " " (1) = 8
        assert_eq!(
            m.end_col,
            8 + u32::try_from(concat!("r[im", "pl demo.unicode]").encode_utf16().count()).unwrap()
        );
        assert_eq!(m.kind, MarkerKind::Impl);
        assert_eq!(m.requirement_id, "demo.unicode");
    }

    #[test]
    fn extracts_heading_embedded_and_scenario_requirements() {
        let md = "# Spec\n\n## Requirements\n\n### Requirement: Heading style [r[demo.head]]\nThe system SHALL persist.\n\n#### Scenario: Happy [r[demo.head.happy]]\n- GIVEN a\n- WHEN b\n- THEN c\n";
        let reqs = extract_spec_requirements(".cairn/specs/demo/spec.md", md);
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].id, "demo.head");
        assert_eq!(reqs[0].strength, "SHALL");
        assert_eq!(reqs[1].id, "demo.head.happy");
        assert_eq!(reqs[1].strength, "SCENARIO");
    }
}
