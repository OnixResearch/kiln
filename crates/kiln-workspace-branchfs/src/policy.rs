//! Lexical path admission, write-scope fencing, symlink confinement, and
//! `O_RDONLY`-only passthrough gating built on `cap-root-core`.

use std::fmt;
use std::path::{Path, PathBuf};

use cap_root_core::{
    AdmissionMode, InternalSymlinkTarget, PathAdmissionError, RootRelativePath, SymlinkTargetError,
};
use kiln_provider_api::workspace_branch::{DEFAULT_DENIED_PREFIXES, WriteScopePolicySpec};

/// Access mode requested when opening a file inside a scoped workspace branch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenMode {
    ReadOnly,
    Write,
}

/// Admission decision for FUSE-3 passthrough versus buffered copy-on-write I/O.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PassthroughDecision {
    /// Clean, non-tombstoned base file opened strictly `O_RDONLY`.
    AllowReadOnlyPassthrough,
    /// Must stay on the VFS/CoW path (either writable or backed by delta).
    RequireCoWBuffered,
    /// Access refused by capability policy (`EACCES`).
    Deny(PolicyError),
}

/// Typed policy refusal returned before any host filesystem mutation occurs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PolicyError {
    /// Path failed `cap-root-core` lexical admission (empty, absolute, `..`).
    LexicalAdmission { path: String, class: &'static str },
    /// Path contains a NUL byte or invalid UTF-8 where UTF-8 is required.
    InvalidEncoding { path: String },
    /// Path targets a permanently denied VCS/control prefix (`.git`, `.pijul`, `.kiln`).
    DeniedPrefix { path: String, prefix: String },
    /// Path is outside the worker's allowed Kiln claim prefixes.
    OutsideAllowedScope { path: String },
    /// Symlink creation is disabled by policy.
    SymlinksDisabled { path: String },
    /// Symlink target escapes the capability root or targets a denied prefix.
    SymlinkTargetDenied {
        link: String,
        target: String,
        reason: String,
    },
    /// Root `.` cannot be mutated as a file/directory target.
    RootMutationDenied,
}

impl PolicyError {
    /// Stable short reason code for audit records (`ScopeViolationRecord`).
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::LexicalAdmission { .. } => "lexical_admission_denied",
            Self::InvalidEncoding { .. } => "invalid_path_encoding",
            Self::DeniedPrefix { .. } => "denied_metadata_prefix",
            Self::OutsideAllowedScope { .. } => "outside_allowed_write_scope",
            Self::SymlinksDisabled { .. } => "symlinks_disabled",
            Self::SymlinkTargetDenied { .. } => "symlink_target_denied",
            Self::RootMutationDenied => "root_mutation_denied",
        }
    }
}

impl fmt::Display for PolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LexicalAdmission { path, class } => {
                write!(
                    formatter,
                    "path '{path}' rejected by cap-root admission ({class})"
                )
            }
            Self::InvalidEncoding { path } => {
                write!(
                    formatter,
                    "path '{path}' contains invalid encoding or NUL byte"
                )
            }
            Self::DeniedPrefix { path, prefix } => {
                write!(formatter, "path '{path}' targets denied prefix '{prefix}'")
            }
            Self::OutsideAllowedScope { path } => {
                write!(
                    formatter,
                    "path '{path}' is outside the branch write scope policy"
                )
            }
            Self::SymlinksDisabled { path } => {
                write!(
                    formatter,
                    "symlink creation at '{path}' is disabled by branch policy"
                )
            }
            Self::SymlinkTargetDenied {
                link,
                target,
                reason,
            } => {
                write!(
                    formatter,
                    "symlink '{link}' -> '{target}' rejected: {reason}"
                )
            }
            Self::RootMutationDenied => {
                write!(formatter, "mutating the workspace root '.' is forbidden")
            }
        }
    }
}

impl std::error::Error for PolicyError {}

/// Compiled capability write-scope policy backed by `cap-root-core`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WriteScopePolicy {
    allowed_prefixes: Vec<RootRelativePath>,
    denied_prefixes: Vec<RootRelativePath>,
    allow_internal_symlinks: bool,
}

impl WriteScopePolicy {
    /// Compile and validate a [`WriteScopePolicySpec`].
    ///
    /// Default VCS metadata prefixes (`.git`, `.pijul`, `.kiln`) are always
    /// merged into the denied list regardless of caller input.
    ///
    /// # Errors
    /// Returns [`PolicyError`] if any configured prefix fails lexical admission.
    pub fn compile(spec: &WriteScopePolicySpec) -> Result<Self, PolicyError> {
        let mut allowed_prefixes = Vec::with_capacity(spec.allowed_prefixes.len());
        let mut whole_repo = false;
        for raw in &spec.allowed_prefixes {
            let trimmed = raw.trim();
            if trimmed == "." {
                // Explicit "." grants whole-repo scope (subject to denied_prefixes),
                // while still validating every remaining configured prefix fail-closed.
                whole_repo = true;
                continue;
            }
            let admitted = admit_prefix(trimmed)?;
            if !whole_repo {
                allowed_prefixes.push(admitted);
            }
        }
        if whole_repo {
            allowed_prefixes.clear();
        }

        let mut denied_prefixes =
            Vec::with_capacity(spec.denied_prefixes.len() + DEFAULT_DENIED_PREFIXES.len());
        for default_denied in DEFAULT_DENIED_PREFIXES {
            denied_prefixes.push(admit_prefix(default_denied)?);
        }
        for raw in &spec.denied_prefixes {
            let admitted = admit_prefix(raw.trim())?;
            if !denied_prefixes.contains(&admitted) {
                denied_prefixes.push(admitted);
            }
        }

        Ok(Self {
            allowed_prefixes,
            denied_prefixes,
            allow_internal_symlinks: spec.allow_internal_symlinks,
        })
    }

    /// Return the normalized allowed prefixes (empty means whole repository,
    /// minus denied prefixes).
    #[must_use]
    pub fn allowed_prefixes(&self) -> &[RootRelativePath] {
        &self.allowed_prefixes
    }

    /// Return the normalized denied prefixes.
    #[must_use]
    pub fn denied_prefixes(&self) -> &[RootRelativePath] {
        &self.denied_prefixes
    }

    /// Return whether internal symlinks are permitted.
    #[must_use]
    pub const fn allow_internal_symlinks(&self) -> bool {
        self.allow_internal_symlinks
    }

    /// Admit a non-root relative path for read-only access beneath the
    /// capability root.
    ///
    /// # Errors
    /// Rejects empty paths, absolute paths, `..` traversal, or NUL bytes.
    pub fn admit_read(&self, raw: impl AsRef<Path>) -> Result<RootRelativePath, PolicyError> {
        let raw_ref = raw.as_ref();
        reject_nul(raw_ref)?;
        RootRelativePath::new(raw_ref, AdmissionMode::NonEmptyRelative)
            .map_err(|error| map_admission_error(raw_ref, &error))
    }

    /// Admit a relative path or `.` (workspace root) for read-only listing or
    /// attribute inspection.
    ///
    /// # Errors
    /// Rejects empty paths, absolute paths, `..` traversal, or NUL bytes.
    pub fn admit_read_or_root(
        &self,
        raw: impl AsRef<Path>,
    ) -> Result<RootRelativePath, PolicyError> {
        let raw_ref = raw.as_ref();
        reject_nul(raw_ref)?;
        RootRelativePath::new(raw_ref, AdmissionMode::RelativeOrRoot)
            .map_err(|error| map_admission_error(raw_ref, &error))
    }

    /// Admit a non-root relative path for mutation (`write`, `create`, `mkdir`,
    /// `unlink`, `rmdir`, `rename`, `link`).
    ///
    /// # Errors
    /// Rejects lexical escapes, any path inside `denied_prefixes`, and any path
    /// outside `allowed_prefixes` when `allowed_prefixes` is non-empty.
    pub fn admit_write(&self, raw: impl AsRef<Path>) -> Result<RootRelativePath, PolicyError> {
        let raw_ref = raw.as_ref();
        reject_nul(raw_ref)?;
        let admitted = RootRelativePath::new(raw_ref, AdmissionMode::NonEmptyRelative)
            .map_err(|error| map_admission_error(raw_ref, &error))?;
        if admitted.is_root() {
            return Err(PolicyError::RootMutationDenied);
        }
        if let Some(denied) = self.matching_denied_prefix(admitted.as_path()) {
            return Err(PolicyError::DeniedPrefix {
                path: path_lossy(admitted.as_path()),
                prefix: path_lossy(denied.as_path()),
            });
        }
        if !self.allowed_prefixes.is_empty() && !self.matches_allowed_prefix(admitted.as_path()) {
            return Err(PolicyError::OutsideAllowedScope {
                path: path_lossy(admitted.as_path()),
            });
        }
        Ok(admitted)
    }

    /// Admit symlink creation at `link_path` pointing to `raw_target`.
    ///
    /// Both the link location (write scope) and the lexically resolved target
    /// (`cap_root_core::InternalSymlinkTarget::resolve`) are enforced. Absolute
    /// targets, targets escaping above the repository root, targets resolving
    /// to `.` itself, and targets landing inside denied prefixes are rejected.
    ///
    /// # Errors
    /// Returns [`PolicyError`] if symlinks are disabled, `link_path` is outside
    /// write scope, or `raw_target` escapes confinement.
    pub fn admit_symlink(
        &self,
        link_path: impl AsRef<Path>,
        raw_target: impl AsRef<Path>,
    ) -> Result<(RootRelativePath, InternalSymlinkTarget), PolicyError> {
        let link_ref = link_path.as_ref();
        let target_ref = raw_target.as_ref();
        reject_nul(link_ref)?;
        reject_nul(target_ref)?;
        if !self.allow_internal_symlinks {
            return Err(PolicyError::SymlinksDisabled {
                path: path_lossy(link_ref),
            });
        }
        let admitted_link = self.admit_write(link_ref)?;
        let resolved = InternalSymlinkTarget::resolve(&admitted_link, target_ref).map_err(
            |error: SymlinkTargetError| PolicyError::SymlinkTargetDenied {
                link: path_lossy(admitted_link.as_path()),
                target: path_lossy(target_ref),
                reason: error.class().to_string(),
            },
        )?;
        if resolved.resolved_target().is_root() {
            return Err(PolicyError::SymlinkTargetDenied {
                link: path_lossy(admitted_link.as_path()),
                target: path_lossy(target_ref),
                reason: "target-resolves-to-root".to_string(),
            });
        }
        if let Some(denied) = self.matching_denied_prefix(resolved.resolved_target().as_path()) {
            return Err(PolicyError::SymlinkTargetDenied {
                link: path_lossy(admitted_link.as_path()),
                target: path_lossy(target_ref),
                reason: format!(
                    "target-inside-denied-prefix:{}",
                    path_lossy(denied.as_path())
                ),
            });
        }
        Ok((admitted_link, resolved))
    }

    /// Decide whether an open request may use kernel/FUSE read-only passthrough
    /// or must stay on the buffered CoW path.
    ///
    /// **Security invariant:** writable opens NEVER receive passthrough
    /// permission. Only clean, non-tombstoned regular files opened strictly
    /// `OpenMode::ReadOnly` are eligible for passthrough.
    #[must_use]
    pub fn admit_open(
        &self,
        raw_path: impl AsRef<Path>,
        mode: OpenMode,
        is_clean_base_regular_file: bool,
    ) -> PassthroughDecision {
        match mode {
            OpenMode::ReadOnly => match self.admit_read(raw_path) {
                Ok(_) if is_clean_base_regular_file => {
                    PassthroughDecision::AllowReadOnlyPassthrough
                }
                Ok(_) => PassthroughDecision::RequireCoWBuffered,
                Err(error) => PassthroughDecision::Deny(error),
            },
            OpenMode::Write => match self.admit_write(raw_path) {
                Ok(_) => PassthroughDecision::RequireCoWBuffered,
                Err(error) => PassthroughDecision::Deny(error),
            },
        }
    }

    /// Normalize a relative path to a forward-slash UTF-8 string for manifests.
    ///
    /// # Errors
    /// Returns [`PolicyError::InvalidEncoding`] if the path is not valid UTF-8.
    pub fn to_manifest_path(path: &Path) -> Result<String, PolicyError> {
        path.to_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| PolicyError::InvalidEncoding {
                path: path_lossy(path),
            })
    }

    fn matching_denied_prefix(&self, candidate: &Path) -> Option<&RootRelativePath> {
        self.denied_prefixes
            .iter()
            .find(|prefix| path_has_component_prefix(candidate, prefix.as_path()))
    }

    fn matches_allowed_prefix(&self, candidate: &Path) -> bool {
        self.allowed_prefixes
            .iter()
            .any(|prefix| path_has_component_prefix(candidate, prefix.as_path()))
    }
}

fn admit_prefix(raw: &str) -> Result<RootRelativePath, PolicyError> {
    let path = Path::new(raw);
    reject_nul(path)?;
    RootRelativePath::new(path, AdmissionMode::NonEmptyRelative)
        .map_err(|error| map_admission_error(path, &error))
}

fn reject_nul(path: &Path) -> Result<(), PolicyError> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.contains(&0) {
        return Err(PolicyError::InvalidEncoding {
            path: path_lossy(path),
        });
    }
    Ok(())
}

fn map_admission_error(raw: &Path, error: &PathAdmissionError) -> PolicyError {
    PolicyError::LexicalAdmission {
        path: path_lossy(raw),
        class: error.class(),
    }
}

fn path_has_component_prefix(candidate: &Path, prefix: &Path) -> bool {
    let mut cand = candidate.components();
    for expected in prefix.components() {
        if cand.next() != Some(expected) {
            return false;
        }
    }
    true
}

fn path_lossy(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Join a normalized `RootRelativePath` beneath a trusted host root directory.
#[must_use]
pub fn join_confined(root: &Path, relative: &RootRelativePath) -> PathBuf {
    if relative.is_root() {
        root.to_path_buf()
    } else {
        root.join(relative.as_path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_prefix_prevents_sibling_prefix_confusion() {
        let spec = WriteScopePolicySpec::for_prefixes(vec!["crates/foo".to_string()]);
        let policy = WriteScopePolicy::compile(&spec).unwrap_or_else(|_| unreachable!());
        assert!(policy.admit_write("crates/foo/src/lib.rs").is_ok());
        assert!(policy.admit_write("crates/foo").is_ok());
        assert!(matches!(
            policy.admit_write("crates/foobar/src/lib.rs"),
            Err(PolicyError::OutsideAllowedScope { .. })
        ));
    }

    #[test]
    fn passthrough_is_strictly_readonly_on_clean_files() {
        let spec = WriteScopePolicySpec::for_prefixes(vec!["crates/a".to_string()]);
        let policy = WriteScopePolicy::compile(&spec).unwrap_or_else(|_| unreachable!());

        assert_eq!(
            policy.admit_open("crates/b/lib.rs", OpenMode::ReadOnly, true),
            PassthroughDecision::AllowReadOnlyPassthrough
        );
        assert_eq!(
            policy.admit_open("crates/a/lib.rs", OpenMode::ReadOnly, false),
            PassthroughDecision::RequireCoWBuffered
        );
        assert_eq!(
            policy.admit_open("crates/a/lib.rs", OpenMode::Write, true),
            PassthroughDecision::RequireCoWBuffered
        );
        assert!(matches!(
            policy.admit_open("crates/b/lib.rs", OpenMode::Write, true),
            PassthroughDecision::Deny(PolicyError::OutsideAllowedScope { .. })
        ));
    }

    #[test]
    fn whole_repo_dot_does_not_skip_validation_of_subsequent_escaping_prefixes() {
        let bad = WriteScopePolicySpec::for_prefixes(vec![
            ".".to_string(),
            "../outside".to_string(),
        ]);
        assert!(matches!(
            WriteScopePolicy::compile(&bad),
            Err(PolicyError::LexicalAdmission { .. })
        ));
    }
}
