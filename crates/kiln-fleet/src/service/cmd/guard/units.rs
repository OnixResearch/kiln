//! Pure `.cairn/claim-units.ncl` parser and repo-relative claim-unit resolution.

const MARKER_FILES: [&str; 3] = ["Cargo.toml", "default.nix", "flake.nix"];
const MAX_MANIFEST_ITEMS: usize = 256;

/// Parsed claim-unit declaration from `.cairn/claim-units.ncl`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct UnitManifest {
    pub(crate) units: Vec<String>,
    pub(crate) generated: Vec<String>,
    pub(crate) shared_append: Vec<String>,
}

/// Classification of one repo-relative file path for claim guarding.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum UnitResolution {
    ExemptGenerated,
    ExemptSharedAppend,
    Unit(String),
}

/// Normalize a repo-relative path to POSIX separators without leading `./` or `/`.
#[must_use]
pub(crate) fn normalize_rel_path(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    let mut trimmed = replaced.as_str();
    while let Some(rest) = trimmed.strip_prefix("./") {
        trimmed = rest;
    }
    trimmed.trim_matches('/').to_owned()
}

/// Parse `units`, `generated`, and `shared_append` string lists from a Nickel manifest.
#[must_use]
pub(crate) fn parse_nickel_manifest(source: &str) -> UnitManifest {
    let cleaned = strip_nickel_comments(source);
    UnitManifest {
        units: extract_string_list(&cleaned, "units").unwrap_or_default(),
        generated: extract_string_list(&cleaned, "generated").unwrap_or_default(),
        shared_append: extract_string_list(&cleaned, "shared_append").unwrap_or_default(),
    }
}

fn strip_nickel_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let (mut in_string, mut escaped, mut in_comment) = (false, false, false);
    for ch in source.chars() {
        if in_comment {
            if ch == '\n' {
                in_comment = false;
                out.push('\n');
            }
            continue;
        }
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '#' {
            in_comment = true;
        } else {
            in_string = ch == '"';
            out.push(ch);
        }
    }
    out
}

fn extract_string_list(cleaned: &str, field: &str) -> Option<Vec<String>> {
    let bytes = cleaned.as_bytes();
    let (mut index, mut in_string, mut escaped) = (0usize, false, false);
    while let Some(&byte) = bytes.get(index) {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if byte == b'"' {
            in_string = true;
        } else if matches_field_at(cleaned, index, field)
            && let Some(tail) = cleaned.get(index.saturating_add(field.len())..)
            && let Some(list) = parse_assigned_list(tail)
        {
            return Some(list);
        }
        index = index.saturating_add(1);
    }
    None
}

fn matches_field_at(text: &str, start: usize, field: &str) -> bool {
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let is_prev_boundary = start == 0
        || text
            .as_bytes()
            .get(start.saturating_sub(1))
            .is_some_and(|b| !is_ident(*b));
    is_prev_boundary
        && text.get(start..).is_some_and(|tail| {
            tail.starts_with(field)
                && tail
                    .as_bytes()
                    .get(field.len())
                    .is_none_or(|b| !is_ident(*b))
        })
}

fn parse_assigned_list(rest: &str) -> Option<Vec<String>> {
    let eq_pos = rest.find('=')?;
    let between = rest.get(..eq_pos)?;
    if between.contains(['{', '}', ',']) {
        return None;
    }
    let inner = rest
        .get(eq_pos.saturating_add(1)..)?
        .trim_start()
        .strip_prefix('[')?;
    parse_quoted_strings_until_close(inner)
}

fn parse_quoted_strings_until_close(input: &str) -> Option<Vec<String>> {
    let mut items = Vec::new();
    let mut chars = input.chars();
    loop {
        match chars.next()? {
            ']' => return Some(items),
            '"' => {
                let mut current = String::new();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => current.push(chars.next()?),
                        other => current.push(other),
                    }
                }
                let trimmed = current.trim();
                if !trimmed.is_empty() && items.len() < MAX_MANIFEST_ITEMS {
                    items.push(trimmed.to_owned());
                }
            }
            ',' | ' ' | '\t' | '\r' | '\n' => {}
            _ => return None,
        }
    }
}

/// Match a single path segment against a `*`-glob pattern segment.
#[must_use]
pub(crate) fn glob_matches_segment(pattern: &str, segment: &str) -> bool {
    let (p_bytes, s_bytes) = (pattern.as_bytes(), segment.as_bytes());
    let (mut pi, mut si, mut star_pi, mut star_si) = (0usize, 0usize, None, 0usize);
    while si < s_bytes.len() {
        if p_bytes.get(pi) == Some(&b'*') {
            star_pi = Some(pi);
            pi = pi.saturating_add(1);
            star_si = si;
        } else if p_bytes.get(pi) == s_bytes.get(si) {
            pi = pi.saturating_add(1);
            si = si.saturating_add(1);
        } else if let Some(saved_pi) = star_pi {
            pi = saved_pi.saturating_add(1);
            star_si = star_si.saturating_add(1);
            si = star_si;
        } else {
            return false;
        }
    }
    while p_bytes.get(pi) == Some(&b'*') {
        pi = pi.saturating_add(1);
    }
    pi == p_bytes.len()
}

/// Return true if `rel_path` matches a `generated` or `shared_append` pattern.
#[must_use]
pub(crate) fn pattern_matches_file(pattern: &str, rel_path: &str) -> bool {
    let (pat, path) = (normalize_rel_path(pattern), normalize_rel_path(rel_path));
    if pat.is_empty() || path.is_empty() {
        return false;
    }
    if !pat.contains('/') {
        if pat.contains('*') {
            let basename = path.rsplit('/').next().unwrap_or(&path);
            return glob_matches_segment(&pat, &path) || glob_matches_segment(&pat, basename);
        }
        return path == pat;
    }
    let pat_segs: Vec<&str> = pat.split('/').collect();
    let path_segs: Vec<&str> = path.split('/').collect();
    pat_segs.len() == path_segs.len()
        && pat_segs
            .iter()
            .zip(path_segs.iter())
            .all(|(p, s)| glob_matches_segment(p, s))
}

/// Resolve a repo-relative file path against a parsed [`UnitManifest`].
#[must_use]
pub(crate) fn resolve_from_manifest(
    manifest: &UnitManifest,
    rel_path: &str,
) -> Option<UnitResolution> {
    let path = normalize_rel_path(rel_path);
    if path.is_empty() {
        return None;
    }
    if manifest
        .generated
        .iter()
        .any(|p| pattern_matches_file(p, &path))
    {
        return Some(UnitResolution::ExemptGenerated);
    }
    if manifest
        .shared_append
        .iter()
        .any(|p| pattern_matches_file(p, &path))
    {
        return Some(UnitResolution::ExemptSharedAppend);
    }
    let path_segs: Vec<&str> = path.split('/').collect();
    let mut best: Option<((usize, usize), String)> = None;
    for raw_pat in &manifest.units {
        let pat = normalize_rel_path(raw_pat);
        if pat.is_empty() {
            continue;
        }
        let pat_segs: Vec<&str> = pat.split('/').collect();
        if path_segs.len() >= pat_segs.len()
            && pat_segs
                .iter()
                .zip(&path_segs)
                .all(|(p, s)| glob_matches_segment(p, s))
            && let Some(prefix) = path_segs.get(..pat_segs.len())
        {
            let score = (
                pat_segs.len(),
                pat_segs.iter().filter(|seg| !seg.contains('*')).count(),
            );
            if best
                .as_ref()
                .is_none_or(|(best_score, _)| score > *best_score)
            {
                best = Some((score, prefix.join("/")));
            }
        }
    }
    best.map(|(_, unit)| UnitResolution::Unit(unit))
}

/// Resolve a repo-relative file path using `.cairn/claim-units.ncl`, falling back
/// to the nearest ancestor containing `Cargo.toml`/`default.nix`/`flake.nix`, else top-level dir.
#[must_use]
pub(crate) fn resolve_unit(repo_root: &std::path::Path, rel_path: &str) -> UnitResolution {
    let normalized = normalize_rel_path(rel_path);
    let manifest_path = repo_root.join(".cairn").join("claim-units.ncl");
    if let Ok(contents) = std::fs::read_to_string(&manifest_path)
        && let Some(resolution) =
            resolve_from_manifest(&parse_nickel_manifest(&contents), &normalized)
    {
        return resolution;
    }
    fallback_unit(repo_root, &normalized)
}

fn fallback_unit(repo_root: &std::path::Path, normalized: &str) -> UnitResolution {
    let segments: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() > 1 {
        for depth in (1..segments.len()).rev() {
            if let Some(prefix) = segments.get(..depth) {
                let candidate = prefix.join("/");
                let dir_path = repo_root.join(&candidate);
                if MARKER_FILES.iter().any(|m| dir_path.join(m).is_file()) {
                    return UnitResolution::Unit(candidate);
                }
            }
        }
    }
    UnitResolution::Unit(
        segments
            .first()
            .map_or_else(|| ".".to_owned(), |s| (*s).to_owned()),
    )
}
