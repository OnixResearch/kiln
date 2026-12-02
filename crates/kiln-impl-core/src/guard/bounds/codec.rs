//! Fleet claim scope parsing, normalization, and containment predicates.

use alloc::string::ToString;

fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}

// r[impl kiln.fleet.scope]
/// Parse and normalize one claim scope.
///
/// # Errors
/// Refuses empty, oversized, non-ASCII or control-bearing fields, malformed
/// repositories and machine labels, absolute or `..` repository paths, and
/// scopes whose subject would exceed the swarm subject bound.
pub fn parse_scope(target: &str, path: &str) -> crate::types::CoreResult<super::model::FleetScope> {
    if !is_scope_field(target, crate::swarm::MAX_REPOSITORY_BYTES) {
        return Err(refusal(
            "fleet_scope_bound",
            "scope.target",
            "scope target is empty, oversized, non-ASCII or contains whitespace",
        ));
    }
    if !is_scope_field(path, crate::swarm::MAX_SCOPE_BYTES) {
        return Err(refusal(
            "fleet_scope_bound",
            "scope.path",
            "scope path is empty, oversized, non-ASCII or contains whitespace",
        ));
    }
    let scope = if target.contains('/') {
        super::model::FleetScope {
            target: super::model::FleetTarget::Repository(repository(target)?),
            path: repository_path(path)?,
        }
    } else {
        super::model::FleetScope {
            target: super::model::FleetTarget::Machine(machine(target)?),
            path: machine_path(path)?,
        }
    };
    if scope_subject(super::model::ClaimVerb::Release, &scope).len()
        > crate::swarm::MAX_SUBJECT_BYTES
    {
        return Err(refusal(
            "fleet_scope_bound",
            "scope",
            "scope subject exceeds the swarm subject bound",
        ));
    }
    Ok(scope)
}

/// Parse `<target> <path>` text, separated by exactly one space.
///
/// # Errors
/// Refuses text without exactly two fields, and every [`parse_scope`] refusal.
pub fn parse_scope_text(text: &str) -> crate::types::CoreResult<super::model::FleetScope> {
    let Some((target, path)) = text.split_once(' ') else {
        return Err(refusal(
            "fleet_scope",
            "scope",
            "scope must be `<target> <path>`",
        ));
    };
    parse_scope(target, path)
}

/// Canonical `CLAIM|RELEASE <target> <path>` subject text.
#[must_use]
pub fn scope_subject(
    verb: super::model::ClaimVerb,
    scope: &super::model::FleetScope,
) -> alloc::string::String {
    alloc::format!(
        "{} {} {}",
        verb.as_str(),
        scope.target_text(),
        scope.path_text()
    )
}

/// Two scopes overlap when they name the same target and either is whole,
/// the paths are equal, or one contains the other at a `/` boundary. Units
/// and absolute machine paths never contain each other.
#[must_use]
pub fn overlaps(a: &super::model::FleetScope, b: &super::model::FleetScope) -> bool {
    contains_scope(a, b) || contains_scope(b, a)
}

/// Directional containment: `outer` covers `inner` when they name the same
/// target and either `outer` is whole, the paths are equal, or `outer` is a
/// `/`-boundary prefix of `inner`.
#[must_use]
pub fn contains_scope(outer: &super::model::FleetScope, inner: &super::model::FleetScope) -> bool {
    if outer.target != inner.target {
        return false;
    }
    match (&outer.path, &inner.path) {
        (super::model::ScopePath::Whole, _) => true,
        (super::model::ScopePath::Path(_), super::model::ScopePath::Whole) => false,
        (super::model::ScopePath::Path(left), super::model::ScopePath::Path(right)) => {
            contains(left, right)
        }
    }
}

/// `outer` equals `inner` or is a `/`-boundary prefix of it.
fn contains(outer: &str, inner: &str) -> bool {
    match inner.strip_prefix(outer) {
        Some("") => true,
        Some(rest) => outer.ends_with('/') || rest.starts_with('/'),
        None => false,
    }
}

fn is_scope_field(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.len() <= maximum && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn repository(target: &str) -> crate::types::CoreResult<alloc::string::String> {
    let is_valid = target.split_once('/').is_some_and(|(owner, name)| {
        is_repository_part(owner) && is_repository_part(name) && !name.contains('/')
    });
    if !is_valid {
        return Err(refusal(
            "fleet_scope_target",
            "scope.target",
            "repository must be `owner/name`",
        ));
    }
    Ok(target.to_ascii_lowercase())
}

fn is_repository_part(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

fn machine(target: &str) -> crate::types::CoreResult<alloc::string::String> {
    let mut bytes = target.bytes();
    let is_valid = bytes
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !is_valid {
        return Err(refusal(
            "fleet_scope_target",
            "scope.target",
            "machine label must match [a-z0-9][a-z0-9-]*",
        ));
    }
    Ok(target.to_string())
}

// `system` is only the whole-machine word; inside a repository it is an
// ordinary path.
fn repository_path(path: &str) -> crate::types::CoreResult<super::model::ScopePath> {
    if path == super::model::WHOLE_REPOSITORY_PATH {
        return Ok(super::model::ScopePath::Whole);
    }
    if path.starts_with('/') {
        return Err(refusal(
            "fleet_scope_path",
            "scope.path",
            "repository path must be relative",
        ));
    }
    let normalized = path
        .strip_prefix("./")
        .unwrap_or(path)
        .trim_end_matches('/');
    if normalized.is_empty() {
        return Ok(super::model::ScopePath::Whole);
    }
    if !are_segments_admitted(normalized) {
        return Err(refusal(
            "fleet_scope_path",
            "scope.path",
            "repository path has an empty, `.` or `..` segment",
        ));
    }
    Ok(super::model::ScopePath::Path(normalized.to_string()))
}

fn machine_path(path: &str) -> crate::types::CoreResult<super::model::ScopePath> {
    if path == super::model::WHOLE_MACHINE_PATH {
        return Ok(super::model::ScopePath::Whole);
    }
    if let Some(relative) = path.strip_prefix('/') {
        let trimmed = relative.trim_end_matches('/');
        if trimmed.is_empty() {
            return Ok(super::model::ScopePath::Whole);
        }
        if !are_segments_admitted(trimmed) {
            return Err(refusal(
                "fleet_scope_path",
                "scope.path",
                "machine path has an empty, `.` or `..` segment",
            ));
        }
        return Ok(super::model::ScopePath::Path(alloc::format!("/{trimmed}")));
    }
    if path.contains('/') || path == "." || path == ".." {
        return Err(refusal(
            "fleet_scope_path",
            "scope.path",
            "machine path must be `system`, a unit name or an absolute path",
        ));
    }
    Ok(super::model::ScopePath::Path(path.to_string()))
}

fn are_segments_admitted(path: &str) -> bool {
    !path.contains('\\')
        && path
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}
