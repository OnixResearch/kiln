//! Pure segment-oriented glob and prefix matching for claim units.

/// Strip leading `./` segments and trailing `/` separators from a repo-relative path.
#[must_use]
pub fn normalize_repo_path(path: &str) -> &str {
    let mut current = path.trim();
    while let Some(rest) = current.strip_prefix("./") {
        current = rest;
    }
    let trimmed = current.trim_end_matches('/');
    if trimmed == "." { "" } else { trimmed }
}

/// Match a single path segment against a wildcard pattern supporting `*` and `?`.
#[must_use]
pub(super) fn segment_matches(pattern: &str, text: &str) -> bool {
    let pat = pattern.as_bytes();
    let txt = text.as_bytes();
    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while let Some(&tb) = txt.get(ti) {
        if pat.get(pi) == Some(&b'*') {
            star_pi = Some(pi);
            pi = pi.saturating_add(1);
            star_ti = ti;
        } else if pat.get(pi) == Some(&tb) || pat.get(pi) == Some(&b'?') {
            pi = pi.saturating_add(1);
            ti = ti.saturating_add(1);
        } else if let Some(sp) = star_pi {
            pi = sp.saturating_add(1);
            star_ti = star_ti.saturating_add(1);
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pat.get(pi) == Some(&b'*') {
        pi = pi.saturating_add(1);
    }
    pi == pat.len()
}

fn segments_match(pat: &[&str], path: &[&str], allow_prefix: bool) -> bool {
    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while let Some(&seg) = path.get(ti) {
        if pat.get(pi) == Some(&"**") {
            star_pi = Some(pi);
            pi = pi.saturating_add(1);
            star_ti = ti;
        } else if pat.get(pi).is_some_and(|p| segment_matches(p, seg)) {
            pi = pi.saturating_add(1);
            ti = ti.saturating_add(1);
        } else if allow_prefix && pi == pat.len() {
            return true;
        } else if let Some(sp) = star_pi {
            pi = sp.saturating_add(1);
            star_ti = star_ti.saturating_add(1);
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pat.get(pi) == Some(&"**") {
        pi = pi.saturating_add(1);
    }
    pi == pat.len()
}

/// Match `pattern` against a repo-relative `path`.
///
/// Supports:
/// - basename wildcards without `/` (e.g. `*.generated.toml`) matching at any depth,
/// - exact paths and directory prefixes (e.g. `Cargo.lock`, `docs`),
/// - segment wildcards and `**` (e.g. `crates/*`, `nix/*`, `crates/*/src/lib.rs`).
#[must_use]
pub fn glob_matches_path(pattern: &str, path: &str) -> bool {
    let pat = normalize_repo_path(pattern);
    let norm = normalize_repo_path(path);
    if pat.is_empty() || norm.is_empty() {
        return false;
    }
    if !pat.contains('/') && (pat.contains('*') || pat.contains('?')) {
        return norm
            .rsplit('/')
            .next()
            .is_some_and(|base| segment_matches(pat, base));
    }
    let pat_segs: alloc::vec::Vec<&str> = pat.split('/').collect();
    let path_segs: alloc::vec::Vec<&str> = norm.split('/').collect();
    segments_match(&pat_segs, &path_segs, true)
}

/// Match a unit declaration pattern (e.g. `crates/*`, `nix/*`, `docs`, `.cairn/changes/*`)
/// against `path`, returning the snapped unit prefix when it matches.
#[must_use]
pub fn match_unit_pattern(pattern: &str, path: &str) -> Option<alloc::string::String> {
    let pat = normalize_repo_path(pattern);
    let norm = normalize_repo_path(path);
    if pat.is_empty() || norm.is_empty() {
        return None;
    }
    let pat_segs: alloc::vec::Vec<&str> = pat.split('/').collect();
    let path_segs: alloc::vec::Vec<&str> = norm.split('/').collect();
    if path_segs.len() < pat_segs.len() {
        return None;
    }
    let prefix = path_segs.get(..pat_segs.len())?;
    let is_all_matched = pat_segs
        .iter()
        .zip(prefix.iter())
        .all(|(p, s)| *p == "**" || segment_matches(p, s));
    if !is_all_matched {
        return None;
    }
    Some(prefix.join("/"))
}
