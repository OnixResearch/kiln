use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::verified::traceability::traceability_id_is_valid;
use crate::verified::workspace_index::{
    extract_code_markers, has_marker_word_boundary, utf16_offset, validate_safe_relative_path,
    IndexedRequirement, WorkspaceIndex,
};

pub const MAX_LSP_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;

pub const LSP_SEVERITY_ERROR: u8 = 1;
pub const LSP_SEVERITY_WARNING: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LspPosition {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LspRange {
    pub start: LspPosition,
    pub end: LspPosition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LspLocation {
    pub uri: String,
    pub range: LspRange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LspMarkupContent {
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LspHover {
    pub contents: LspMarkupContent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<LspRange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LspDiagnostic {
    pub range: LspRange,
    pub severity: u8,
    pub code: String,
    pub source: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LspCommand {
    pub title: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LspCodeAction {
    pub title: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<LspCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LspFramingError {
    MissingContentLength,
    ConflictingContentLength,
    InvalidHeader(String),
    InvalidContentLength(String),
    MessageTooLarge { length: usize, max: usize },
}

impl fmt::Display for LspFramingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingContentLength => write!(f, "missing Content-Length header"),
            Self::ConflictingContentLength => {
                write!(f, "conflicting Content-Length headers")
            }
            Self::InvalidHeader(line) => write!(f, "malformed LSP header line: {line}"),
            Self::InvalidContentLength(val) => write!(f, "invalid Content-Length value: {val}"),
            Self::MessageTooLarge { length, max } => {
                write!(f, "LSP message size {length} exceeds maximum {max} bytes")
            }
        }
    }
}

impl std::error::Error for LspFramingError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LspUriError {
    UnsupportedScheme(String),
    InvalidAuthority(String),
    InvalidPercentEncoding,
    ForbiddenPathSegment(String),
    OutsideRoot { uri: String, root: String },
    InvalidRelativePath(String),
}

impl fmt::Display for LspUriError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedScheme(uri) => write!(f, "unsupported URI scheme: {uri}"),
            Self::InvalidAuthority(uri) => write!(f, "disallowed URI authority: {uri}"),
            Self::InvalidPercentEncoding => write!(f, "malformed percent encoding in URI"),
            Self::ForbiddenPathSegment(seg) => write!(f, "forbidden path segment in URI: {seg}"),
            Self::OutsideRoot { uri, root } => {
                write!(f, "URI {uri} is outside workspace root {root}")
            }
            Self::InvalidRelativePath(path) => write!(f, "invalid relative path: {path}"),
        }
    }
}

impl std::error::Error for LspUriError {}

/// Encode a JSON-RPC 2.0 payload with an LSP `Content-Length` header.
#[must_use]
pub fn encode_lsp_message(payload: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{}", payload.len(), payload)
}

/// Parse LSP header lines (excluding the trailing blank separator line) and
/// return the validated `Content-Length` bounded by `MAX_LSP_MESSAGE_BYTES`.
pub fn parse_lsp_headers(headers: &str) -> Result<usize, LspFramingError> {
    let mut content_length: Option<usize> = None;
    for raw_line in headers.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if line.len() > MAX_HEADER_LINE_BYTES {
            return Err(LspFramingError::InvalidHeader(
                "header line exceeds limit".to_string(),
            ));
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(LspFramingError::InvalidHeader(line.to_string()));
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            let trimmed = value.trim();
            if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err(LspFramingError::InvalidContentLength(trimmed.to_string()));
            }
            let parsed = trimmed
                .parse::<usize>()
                .map_err(|_| LspFramingError::InvalidContentLength(trimmed.to_string()))?;
            if parsed > MAX_LSP_MESSAGE_BYTES {
                return Err(LspFramingError::MessageTooLarge {
                    length: parsed,
                    max: MAX_LSP_MESSAGE_BYTES,
                });
            }
            if let Some(prev) = content_length {
                if prev != parsed {
                    return Err(LspFramingError::ConflictingContentLength);
                }
            }
            content_length = Some(parsed);
        }
    }
    content_length.ok_or(LspFramingError::MissingContentLength)
}

/// Strictly confine a `file://` URI to `root_abs` and return a normalized
/// workspace-relative path using `/` separators.
pub fn uri_to_relative_path(root_abs: &str, uri: &str) -> Result<String, LspUriError> {
    let rest = uri
        .strip_prefix("file://")
        .ok_or_else(|| LspUriError::UnsupportedScheme(uri.to_string()))?;
    let raw_path = if rest.starts_with('/') {
        rest
    } else if let Some(after_host) = rest.strip_prefix("localhost/") {
        // Keep the leading `/`
        let offset = "localhost".len();
        let _ = after_host;
        &rest[offset..]
    } else {
        return Err(LspUriError::InvalidAuthority(uri.to_string()));
    };

    let decoded = percent_decode(raw_path)?;
    if decoded.contains('\0') || decoded.contains('\\') || !decoded.starts_with('/') {
        return Err(LspUriError::ForbiddenPathSegment(decoded));
    }

    // Reject any `..` segment BEFORE prefix stripping or normalization.
    if decoded.split('/').any(|seg| seg == "..") {
        return Err(LspUriError::ForbiddenPathSegment("..".to_string()));
    }

    let root_norm = normalize_abs_posix(root_abs)?;
    let path_norm = normalize_abs_posix(&decoded)?;

    let relative = if root_norm == "/" {
        path_norm.strip_prefix('/').unwrap_or(&path_norm)
    } else if path_norm == root_norm {
        ""
    } else if let Some(suffix) = path_norm
        .strip_prefix(&root_norm)
        .and_then(|s| s.strip_prefix('/'))
    {
        suffix
    } else {
        return Err(LspUriError::OutsideRoot {
            uri: uri.to_string(),
            root: root_abs.to_string(),
        });
    };

    if relative.is_empty() {
        return Err(LspUriError::InvalidRelativePath(".".to_string()));
    }
    validate_safe_relative_path(relative)
        .map_err(|_| LspUriError::InvalidRelativePath(relative.to_string()))?;
    Ok(relative.to_string())
}

/// Convert a confined relative workspace path and absolute workspace root to a `file://` URI.
pub fn relative_path_to_uri(root_abs: &str, rel_path: &str) -> Result<String, LspUriError> {
    validate_safe_relative_path(rel_path)
        .map_err(|_| LspUriError::InvalidRelativePath(rel_path.to_string()))?;
    let root_norm = normalize_abs_posix(root_abs)?;
    let joined = if root_norm == "/" {
        format!("/{rel_path}")
    } else {
        format!("{root_norm}/{rel_path}")
    };
    Ok(format!("file://{}", percent_encode_path(&joined)))
}

/// Compute Markdown hover information when cursor is on a Cairn marker (`r[impl <id>]`,
/// `r[verify <id>]`, or bare `r[<id>]` in a spec).
#[must_use]
pub fn lsp_hover(
    index: &WorkspaceIndex,
    uri: &str,
    text: &str,
    line: u32,
    col: u32,
) -> Option<LspHover> {
    let target = marker_at_position(uri, text, line, col)?;
    let req = index.requirements.get(&target.requirement_id)?;
    let (impl_count, verify_count) = marker_counts_for_requirement(index, &req.id);
    let markdown = format_requirement_hover_markdown(req, impl_count, verify_count);
    Some(LspHover {
        contents: LspMarkupContent {
            kind: "markdown".to_string(),
            value: markdown,
        },
        range: Some(target.range),
    })
}

/// Resolve go-to-definition locations for a Cairn marker at `(line, col)`:
/// - `r[impl <id>]` / `r[verify <id>]` -> jumps to requirement definition in `.cairn/specs/.../spec.md`
/// - `r[<id>]` in a spec -> jumps to all `impl` / `verify` marker locations in source/test files
#[must_use]
pub fn lsp_definition(
    index: &WorkspaceIndex,
    uri: &str,
    text: &str,
    line: u32,
    col: u32,
) -> Vec<LspLocation> {
    let inferred_root = infer_root_from_uri(index, uri);
    lsp_definition_impl(index, inferred_root.as_deref(), uri, text, line, col)
}

/// Same as `lsp_definition`, using an explicit workspace root path for `file://` URIs.
#[must_use]
pub fn lsp_definition_with_root(
    index: &WorkspaceIndex,
    root_abs: &str,
    uri: &str,
    text: &str,
    line: u32,
    col: u32,
) -> Vec<LspLocation> {
    lsp_definition_impl(index, Some(root_abs), uri, text, line, col)
}

fn lsp_definition_impl(
    index: &WorkspaceIndex,
    root_abs: Option<&str>,
    uri: &str,
    text: &str,
    line: u32,
    col: u32,
) -> Vec<LspLocation> {
    let Some(target) = marker_at_position(uri, text, line, col) else {
        return Vec::new();
    };
    let format_uri = |rel_path: &str| -> String {
        match root_abs {
            Some(root) => {
                relative_path_to_uri(root, rel_path).unwrap_or_else(|_| rel_path.to_string())
            }
            None => {
                if uri.starts_with("file://") {
                    format!("file:///{rel_path}")
                } else {
                    rel_path.to_string()
                }
            }
        }
    };

    if target.is_declaration {
        index
            .markers
            .iter()
            .filter(|m| m.requirement_id == target.requirement_id)
            .map(|m| LspLocation {
                uri: format_uri(&m.path),
                range: LspRange {
                    start: LspPosition {
                        line: m.line,
                        character: m.col,
                    },
                    end: LspPosition {
                        line: m.line,
                        character: m.end_col,
                    },
                },
            })
            .collect()
    } else {
        let Some(req) = index.requirements.get(&target.requirement_id) else {
            return Vec::new();
        };
        let target_line = req.line.saturating_sub(1);
        vec![LspLocation {
            uri: format_uri(&req.spec_path),
            range: LspRange {
                start: LspPosition {
                    line: target_line,
                    character: req.col,
                },
                end: LspPosition {
                    line: target_line,
                    character: req.end_col,
                },
            },
        }]
    }
}

/// Produce LSP diagnostics for unknown/orphaned requirement markers and malformed marker syntax.
#[must_use]
pub fn lsp_diagnostics(index: &WorkspaceIndex, uri: &str, text: &str) -> Vec<LspDiagnostic> {
    let is_spec = is_spec_uri(uri);
    let mut diagnostics = Vec::new();

    for (line_idx, line) in text.lines().enumerate() {
        let line_num = u32::try_from(line_idx).unwrap_or(u32::MAX);
        let is_comment_or_md = is_spec || uri.ends_with(".md") || line_looks_like_comment(line);

        let mut cursor = 0usize;
        while let Some(offset) = line[cursor..].find("r[") {
            let raw_start = cursor + offset;
            let body_start = raw_start + 2;
            if !has_marker_word_boundary(line, raw_start) {
                cursor = body_start;
                continue;
            }
            // Ignore quoted literal `"r["` in code.
            if line[body_start..].starts_with('"') || line[body_start..].starts_with('\'') {
                cursor = body_start;
                continue;
            }

            let start_col = utf16_offset(line, raw_start);
            let Some(end_offset) = line[body_start..].find(']') else {
                // Unclosed `r[` — report if it looks like an attempted marker.
                let tail = line[body_start..].trim_start();
                if is_comment_or_md
                    || tail.starts_with("impl")
                    || tail.starts_with("verify")
                    || tail.starts_with("depends")
                    || tail.starts_with("related")
                {
                    let end_col = utf16_offset(line, line.len());
                    diagnostics.push(LspDiagnostic {
                        range: single_line_range(line_num, start_col, end_col),
                        severity: LSP_SEVERITY_ERROR,
                        code: "cairn.malformed_marker".to_string(),
                        source: "cairn".to_string(),
                        message: "unclosed traceability marker `r[...` missing closing `]`"
                            .to_string(),
                    });
                }
                break;
            };

            let body_end = body_start + end_offset;
            let raw_end = body_end + 1;
            let end_col = utf16_offset(line, raw_end);
            let body = &line[body_start..body_end];
            let trimmed_body = body.trim();
            let range = single_line_range(line_num, start_col, end_col);

            if trimmed_body == "..." {
                cursor = raw_end;
                continue;
            }

            if trimmed_body.is_empty() {
                if is_comment_or_md {
                    diagnostics.push(LspDiagnostic {
                        range,
                        severity: LSP_SEVERITY_ERROR,
                        code: "cairn.malformed_marker".to_string(),
                        source: "cairn".to_string(),
                        message: "empty traceability marker `r[]`".to_string(),
                    });
                }
                cursor = raw_end;
                continue;
            }

            let parts: Vec<&str> = trimmed_body.split_whitespace().collect();
            match parts.as_slice() {
                [single] => {
                    if *single == "impl"
                        || *single == "verify"
                        || *single == "depends"
                        || *single == "related"
                    {
                        diagnostics.push(LspDiagnostic {
                            range,
                            severity: LSP_SEVERITY_ERROR,
                            code: "cairn.malformed_marker".to_string(),
                            source: "cairn".to_string(),
                            message: format!("marker `r[{single}]` is missing a requirement ID"),
                        });
                    } else if is_spec {
                        let req_id = single.split('+').next().unwrap_or(single);
                        if !traceability_id_is_valid(req_id) {
                            diagnostics.push(LspDiagnostic {
                                range,
                                severity: LSP_SEVERITY_ERROR,
                                code: "cairn.malformed_marker".to_string(),
                                source: "cairn".to_string(),
                                message: format!(
                                    "malformed requirement ID `{req_id}` in spec marker"
                                ),
                            });
                        }
                    } else if is_comment_or_md
                        && !single.bytes().all(|b| b.is_ascii_digit())
                        && !is_backticked(line, raw_start, raw_end)
                    {
                        let req_id = single.split('+').next().unwrap_or(single);
                        if !traceability_id_is_valid(req_id) {
                            diagnostics.push(LspDiagnostic {
                                range,
                                severity: LSP_SEVERITY_ERROR,
                                code: "cairn.malformed_marker".to_string(),
                                source: "cairn".to_string(),
                                message: format!(
                                    "malformed traceability marker `r[{trimmed_body}]`"
                                ),
                            });
                        }
                    }
                }
                [verb, raw_id] => {
                    let known_verb = matches!(*verb, "impl" | "verify" | "depends" | "related");
                    if !known_verb {
                        if is_comment_or_md && !is_backticked(line, raw_start, raw_end) {
                            diagnostics.push(LspDiagnostic {
                                range,
                                severity: LSP_SEVERITY_ERROR,
                                code: "cairn.malformed_marker".to_string(),
                                source: "cairn".to_string(),
                                message: format!(
                                    "unsupported traceability marker verb `{verb}` (expected impl, verify, depends, or related)"
                                ),
                            });
                        }
                    } else {
                        let req_id = raw_id.split('+').next().unwrap_or(raw_id);
                        if req_id == "..." {
                            cursor = raw_end;
                            continue;
                        }
                        if !traceability_id_is_valid(req_id) {
                            diagnostics.push(LspDiagnostic {
                                range,
                                severity: LSP_SEVERITY_ERROR,
                                code: "cairn.malformed_marker".to_string(),
                                source: "cairn".to_string(),
                                message: format!(
                                    "malformed requirement ID `{req_id}` in `r[{verb} ...]`"
                                ),
                            });
                        } else if !index.requirements.contains_key(req_id) {
                            diagnostics.push(LspDiagnostic {
                                range,
                                severity: LSP_SEVERITY_WARNING,
                                code: "cairn.unknown_requirement".to_string(),
                                source: "cairn".to_string(),
                                message: format!(
                                    "unknown or orphaned requirement ID `{req_id}` in `r[{verb} {req_id}]`"
                                ),
                            });
                        }
                    }
                }
                _ => {
                    let first = parts.first().copied().unwrap_or_default();
                    if is_comment_or_md
                        || matches!(first, "impl" | "verify" | "depends" | "related")
                    {
                        diagnostics.push(LspDiagnostic {
                            range,
                            severity: LSP_SEVERITY_ERROR,
                            code: "cairn.malformed_marker".to_string(),
                            source: "cairn".to_string(),
                            message: format!(
                                "malformed traceability marker `r[{trimmed_body}]`: expected `r[verb id]`"
                            ),
                        });
                    }
                }
            }

            cursor = raw_end;
        }
    }

    diagnostics
}

/// Emit structured LSP code actions for markers or change files intersecting `range`.
#[must_use]
pub fn lsp_code_actions(
    index: &WorkspaceIndex,
    uri: &str,
    text: &str,
    range: LspRange,
) -> Vec<LspCodeAction> {
    let mut actions = Vec::new();
    let mut seen_req_ids = BTreeSet::new();

    for (line_idx, line) in text.lines().enumerate() {
        let line_num = u32::try_from(line_idx).unwrap_or(u32::MAX);
        if line_num < range.start.line || line_num > range.end.line {
            continue;
        }
        for marker in extract_code_markers(uri, line) {
            let intersects = if range.start.line == range.end.line
                && range.start.character == range.end.character
            {
                // Point cursor: include any marker on this line or covering cursor
                true
            } else {
                let r_start = if line_num == range.start.line {
                    range.start.character
                } else {
                    0
                };
                let r_end = if line_num == range.end.line {
                    range.end.character
                } else {
                    u32::MAX
                };
                marker.end_col >= r_start && marker.col <= r_end
            };
            if intersects && seen_req_ids.insert(marker.requirement_id.clone()) {
                let id = marker.requirement_id;
                actions.push(LspCodeAction {
                    title: format!("Cairn: Inspect requirement {id}"),
                    kind: "quickfix".to_string(),
                    command: Some(LspCommand {
                        title: format!("Cairn: Inspect requirement {id}"),
                        command: "cairn.inspectRequirement".to_string(),
                        arguments: vec![json!(id)],
                    }),
                    data: Some(json!({ "requirement_id": id })),
                });
            }
        }
    }

    let mut matched_changes = BTreeSet::new();
    if let Some(change_name) = extract_change_name_from_uri(uri) {
        matched_changes.insert(change_name);
    }
    for (name, summary) in &index.changes {
        if seen_req_ids
            .iter()
            .any(|id| summary.referenced_requirements.contains(id))
        {
            matched_changes.insert(name.clone());
        }
    }

    if !matched_changes.is_empty() {
        for change in matched_changes {
            actions.push(LspCodeAction {
                title: format!("Cairn: Check change readiness ({change})"),
                kind: "source".to_string(),
                command: Some(LspCommand {
                    title: "Cairn: Check change readiness".to_string(),
                    command: "cairn.checkChangeReadiness".to_string(),
                    arguments: vec![json!(change)],
                }),
                data: Some(json!({ "change": change })),
            });
        }
    } else if !seen_req_ids.is_empty() {
        actions.push(LspCodeAction {
            title: "Cairn: Check change readiness".to_string(),
            kind: "source".to_string(),
            command: Some(LspCommand {
                title: "Cairn: Check change readiness".to_string(),
                command: "cairn.checkChangeReadiness".to_string(),
                arguments: Vec::new(),
            }),
            data: None,
        });
    }

    actions
}

struct CursorMarker {
    requirement_id: String,
    range: LspRange,
    is_declaration: bool,
}

fn marker_at_position(uri: &str, text: &str, line: u32, col: u32) -> Option<CursorMarker> {
    let line_str = text.lines().nth(line as usize)?;
    let is_spec = is_spec_uri(uri);

    if !is_spec {
        for marker in extract_code_markers(uri, line_str) {
            if col >= marker.col && col <= marker.end_col {
                return Some(CursorMarker {
                    requirement_id: marker.requirement_id,
                    range: single_line_range(line, marker.col, marker.end_col),
                    is_declaration: false,
                });
            }
        }
    }

    // Scan for `r[depends/related <id>]` or bare `r[<id>]` in spec files.
    let mut cursor = 0usize;
    while let Some(offset) = line_str[cursor..].find("r[") {
        let raw_start = cursor + offset;
        let body_start = raw_start + 2;
        if !has_marker_word_boundary(line_str, raw_start) {
            cursor = body_start;
            continue;
        }
        let Some(end_offset) = line_str[body_start..].find(']') else {
            break;
        };
        let body_end = body_start + end_offset;
        let raw_end = body_end + 1;
        let start_col = utf16_offset(line_str, raw_start);
        let end_col = utf16_offset(line_str, raw_end);

        if col >= start_col && col <= end_col {
            let body = line_str[body_start..body_end].trim();
            let parts: Vec<&str> = body.split_whitespace().collect();
            match parts.as_slice() {
                [single] if is_spec => {
                    let id = single.split('+').next().unwrap_or(single);
                    if id != "..." && traceability_id_is_valid(id) {
                        return Some(CursorMarker {
                            requirement_id: id.to_string(),
                            range: single_line_range(line, start_col, end_col),
                            is_declaration: true,
                        });
                    }
                }
                [verb, raw_id] if matches!(*verb, "impl" | "verify" | "depends" | "related") => {
                    let id = raw_id.split('+').next().unwrap_or(raw_id);
                    if id != "..." && traceability_id_is_valid(id) {
                        return Some(CursorMarker {
                            requirement_id: id.to_string(),
                            range: single_line_range(line, start_col, end_col),
                            is_declaration: false,
                        });
                    }
                }
                _ => {}
            }
        }
        cursor = raw_end;
    }

    None
}

fn marker_counts_for_requirement(index: &WorkspaceIndex, req_id: &str) -> (usize, usize) {
    let mut impl_count = 0usize;
    let mut verify_count = 0usize;
    for marker in &index.markers {
        if marker.requirement_id == req_id {
            match marker.kind {
                crate::verified::workspace_index::MarkerKind::Impl => impl_count += 1,
                crate::verified::workspace_index::MarkerKind::Verify => verify_count += 1,
            }
        }
    }
    (impl_count, verify_count)
}

fn format_requirement_hover_markdown(
    req: &IndexedRequirement,
    impl_count: usize,
    verify_count: usize,
) -> String {
    format!(
        "### Requirement `{}`\n\n- **Strength**: `{}`\n- **Spec**: `{}:{}`\n- **Coverage**: {} `impl`, {} `verify`\n\n{}",
        req.id, req.strength, req.spec_path, req.line, impl_count, verify_count, req.statement
    )
}

fn single_line_range(line: u32, start_char: u32, end_char: u32) -> LspRange {
    LspRange {
        start: LspPosition {
            line,
            character: start_char,
        },
        end: LspPosition {
            line,
            character: end_char,
        },
    }
}

fn is_spec_uri(uri: &str) -> bool {
    uri.ends_with("/spec.md") && uri.contains(".cairn/specs/")
}

fn extract_change_name_from_uri(uri: &str) -> Option<String> {
    let idx = uri.find(".cairn/changes/")?;
    let rest = &uri[idx + ".cairn/changes/".len()..];
    let (name, _) = rest.split_once('/')?;
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

fn line_looks_like_comment(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with('#')
        || trimmed.starts_with("--")
}

fn is_backticked(line: &str, raw_start: usize, raw_end: usize) -> bool {
    line[..raw_start].ends_with('`') && line[raw_end..].starts_with('`')
}

fn infer_root_from_uri(index: &WorkspaceIndex, uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let path_str = if rest.starts_with('/') {
        rest
    } else {
        rest.strip_prefix("localhost")?
    };
    let decoded = percent_decode(path_str).ok()?;
    for rel in index.files.keys() {
        let suffix = format!("/{rel}");
        if let Some(prefix) = decoded.strip_suffix(&suffix) {
            if prefix.is_empty() {
                return Some("/".to_string());
            }
            return Some(prefix.to_string());
        }
    }
    None
}

fn percent_decode(input: &str) -> Result<String, LspUriError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(LspUriError::InvalidPercentEncoding);
            }
            let hi = hex_val(bytes[i + 1]).ok_or(LspUriError::InvalidPercentEncoding)?;
            let lo = hex_val(bytes[i + 2]).ok_or(LspUriError::InvalidPercentEncoding)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| LspUriError::InvalidPercentEncoding)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

fn normalize_abs_posix(path: &str) -> Result<String, LspUriError> {
    if !path.starts_with('/') {
        return Err(LspUriError::ForbiddenPathSegment(path.to_string()));
    }
    let mut parts = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => return Err(LspUriError::ForbiddenPathSegment("..".to_string())),
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        Ok("/".to_string())
    } else {
        Ok(format!("/{}", parts.join("/")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verified::workspace_index::{
        apply_index_updates, classify_workspace_path, plan_index_refresh, WorkspaceFileContent,
        WorkspaceFileInput,
    };

    fn sample_index() -> WorkspaceIndex {
        let spec = "# Demo\n\n## Requirements\n\n### Requirement: Work\nr[demo.work] The system MUST work reliably.\n\n#### Scenario: Happy\nr[demo.work.happy]\n- GIVEN valid input\n- WHEN processed\n- THEN output is exact\n";
        let src = concat!("// r[im", "pl demo.work]\nfn work() {}\n");
        let tasks = "- [ ] [serial] Implement r[demo.work]\n";
        let contents = vec![
            WorkspaceFileContent {
                path: ".cairn/specs/demo/spec.md".to_string(),
                size_bytes: spec.len() as u64,
                blake3: crate::verified::evidence::Blake3Hex::from_bytes(spec.as_bytes()),
                kind: classify_workspace_path(".cairn/specs/demo/spec.md"),
                text: spec.to_string(),
            },
            WorkspaceFileContent {
                path: "src/lib.rs".to_string(),
                size_bytes: src.len() as u64,
                blake3: crate::verified::evidence::Blake3Hex::from_bytes(src.as_bytes()),
                kind: classify_workspace_path("src/lib.rs"),
                text: src.to_string(),
            },
            WorkspaceFileContent {
                path: ".cairn/changes/my-change/tasks.md".to_string(),
                size_bytes: tasks.len() as u64,
                blake3: crate::verified::evidence::Blake3Hex::from_bytes(tasks.as_bytes()),
                kind: classify_workspace_path(".cairn/changes/my-change/tasks.md"),
                text: tasks.to_string(),
            },
        ];
        let inputs: Vec<_> = contents
            .iter()
            .map(|c| WorkspaceFileInput {
                path: c.path.clone(),
                size_bytes: c.size_bytes,
                blake3: c.blake3.clone(),
                kind: c.kind,
            })
            .collect();
        let plan = plan_index_refresh(None, &inputs).unwrap();
        apply_index_updates(None, &plan, &contents).unwrap()
    }

    #[test]
    fn hover_and_bidirectional_definition_work() {
        let index = sample_index();
        let src = concat!("// r[im", "pl demo.work]\nfn work() {}\n");
        let hover = lsp_hover(&index, "file:///repo/src/lib.rs", src, 0, 8).unwrap();
        assert!(hover.contents.value.contains("demo.work"));
        assert!(hover.contents.value.contains("MUST"));
        assert!(hover
            .contents
            .value
            .contains("The system MUST work reliably."));
        assert!(hover.contents.value.contains(".cairn/specs/demo/spec.md:6"));

        let defs = lsp_definition_with_root(&index, "/repo", "file:///repo/src/lib.rs", src, 0, 8);
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].uri, "file:///repo/.cairn/specs/demo/spec.md");
        assert_eq!(defs[0].range.start.line, 5);

        // Reverse definition: from spec requirement to code impl
        let spec = "# Demo\n\n## Requirements\n\n### Requirement: Work\nr[demo.work] The system MUST work reliably.\n";
        let rev_defs = lsp_definition_with_root(
            &index,
            "/repo",
            "file:///repo/.cairn/specs/demo/spec.md",
            spec,
            5,
            3,
        );
        assert_eq!(rev_defs.len(), 1);
        assert_eq!(rev_defs[0].uri, "file:///repo/src/lib.rs");
        assert_eq!(rev_defs[0].range.start.line, 0);
    }

    #[test]
    fn diagnostics_flag_orphaned_and_malformed_markers() {
        let index = sample_index();
        let src = concat!(
            "// r[im",
            "pl demo.work]\n",
            "// r[im",
            "pl demo.missing]\n",
            "// r[ver",
            "ify bad/id]\n",
            "// r[im",
            "pl unclosed\n",
            "// r[bogus demo.work]\n",
        );
        let diags = lsp_diagnostics(&index, "file:///repo/src/lib.rs", src);
        assert_eq!(diags.len(), 4);
        assert_eq!(diags[0].range.start.line, 1);
        assert_eq!(diags[0].code, "cairn.unknown_requirement");
        assert_eq!(diags[1].range.start.line, 2);
        assert_eq!(diags[1].code, "cairn.malformed_marker");
        assert_eq!(diags[2].range.start.line, 3);
        assert_eq!(diags[2].code, "cairn.malformed_marker");
        assert_eq!(diags[3].range.start.line, 4);
        assert_eq!(diags[3].code, "cairn.malformed_marker");
    }

    #[test]
    fn code_actions_emit_inspect_and_readiness_actions() {
        let index = sample_index();
        let src = concat!("// r[im", "pl demo.work]\nfn work() {}\n");
        let actions = lsp_code_actions(
            &index,
            "file:///repo/src/lib.rs",
            src,
            single_line_range(0, 5, 5),
        );
        assert!(actions
            .iter()
            .any(|a| a.title == "Cairn: Inspect requirement demo.work"));
        assert!(actions
            .iter()
            .any(|a| a.title.starts_with("Cairn: Check change readiness")));
    }

    #[test]
    fn framing_and_uri_confinement_reject_oversized_and_traversal() {
        let msg = encode_lsp_message(r#"{"jsonrpc":"2.0"}"#);
        assert!(msg.starts_with("Content-Length: 17\r\n\r\n"));
        assert_eq!(parse_lsp_headers("Content-Length: 17\r\n").unwrap(), 17);
        assert_eq!(
            parse_lsp_headers("content-length: 4194304\r\n").unwrap(),
            4_194_304
        );
        assert!(matches!(
            parse_lsp_headers("Content-Length: 4194305\r\n"),
            Err(LspFramingError::MessageTooLarge { .. })
        ));
        assert!(matches!(
            parse_lsp_headers("X-Other: 1\r\n"),
            Err(LspFramingError::MissingContentLength)
        ));

        assert_eq!(
            uri_to_relative_path("/tmp/repo", "file:///tmp/repo/src/main.rs").unwrap(),
            "src/main.rs"
        );
        assert!(matches!(
            uri_to_relative_path("/tmp/repo", "file:///tmp/repo/../etc/passwd"),
            Err(LspUriError::ForbiddenPathSegment(_))
        ));
        assert!(matches!(
            uri_to_relative_path("/tmp/repo", "file:///tmp/repo/%2e%2e/etc/passwd"),
            Err(LspUriError::ForbiddenPathSegment(_))
        ));
        assert!(matches!(
            uri_to_relative_path("/tmp/repo", "file:///tmp/repo2/src/main.rs"),
            Err(LspUriError::OutsideRoot { .. })
        ));
        assert!(matches!(
            uri_to_relative_path("/tmp/repo", "https://example.com/a"),
            Err(LspUriError::UnsupportedScheme(_))
        ));
    }
}
