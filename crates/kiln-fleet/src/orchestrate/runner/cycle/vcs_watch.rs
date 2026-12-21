//! Pure, strictly read-only, bounded VCS head observer for
//! [`super::rollout_loop`] and [`super::Dispatcher`].
//!
//! Reads repository head revisions directly via bounded `std::fs` reads:
//! - Standard Git checkouts (`.git/HEAD`, loose refs under `refs/`, `packed-refs`)
//! - Git worktrees (`.git` `gitdir:` pointer + `commondir` pointer)
//! - Colocated `jj` + `git` checkouts (authoritative Git commit SHA from
//!   `.git/HEAD` alongside optional `.jj/repo/op_heads/heads` metadata)
//! - Pure `jj` checkouts (`.jj/repo/op_heads/heads` operation head IDs,
//!   including secondary `jj` workspaces where `.jj/repo` is a pointer file)
//!
//! Safety invariants:
//! - Strictly read-only: ZERO subprocess spawns, ZERO git/jj mutations, ZERO
//!   platform-specific POSIX extensions (portable `std::fs` only).
//! - Strictly bounded file reads and directory scans.
//! - Rejects symlinks on control/ref files, path traversal (`..`), absolute
//!   ref paths, control bytes, oversized files, and malformed revision tokens
//!   fail-closed.

use std::io::Read as _;

/// Hard byte cap for small VCS control and ref files (`.git`, `HEAD`,
/// `commondir`, loose refs, `.jj/repo` workspace pointer).
pub const MAX_VCS_CONTROL_FILE_BYTES: usize = 4_096;

/// Hard byte cap when scanning a `packed-refs` file.
pub const MAX_PACKED_REFS_BYTES: usize = 512 * 1_024;

/// Minimum accepted ASCII hex revision length (short Git SHA or full SHA/op ID).
pub const MIN_VCS_HEX_REV_BYTES: usize = 7;

/// Maximum accepted revision token length (covers Git SHA-1 40, Git SHA-256 64,
/// and Jujutsu operation head 128 hex chars).
pub const MAX_VCS_REV_BYTES: usize = 128;

/// Maximum accepted symbolic ref name length (e.g. `refs/heads/...`).
pub const MAX_VCS_REF_NAME_BYTES: usize = 256;

/// Maximum symbolic-ref indirection hops allowed before failing closed.
pub const MAX_SYMREF_DEPTH: usize = 4;

/// Hard cap on directory entries inspected under `.jj/repo/op_heads/heads`.
pub const MAX_JJ_OP_HEADS_ENTRIES: usize = 64;

/// Checkout layout observed for a repository directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VcsCheckoutKind {
    /// Standard `.git/` repository directory.
    Git,
    /// Git worktree with `.git` `gitdir:` pointer file.
    GitWorktree,
    /// Colocated `jj` + `git` checkout (authoritative revision read from Git `HEAD`).
    JjColocatedGit,
    /// Pure `jj` checkout without `.git` (revision read from `.jj/repo/op_heads/heads`).
    JjOpHead,
}

/// Read-only snapshot of a checkout's current VCS head revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedCheckoutHead {
    pub kind: VcsCheckoutKind,
    /// Validated ASCII hex commit SHA (Git / colocated `jj`) or `jj` op-head ID.
    pub rev: String,
    /// Symbolic Git ref resolved from `HEAD` (e.g. `refs/heads/main`), if any.
    pub symbolic_ref: Option<String>,
    /// Observed `jj` operation head ID when `.jj/repo/op_heads/heads` is present.
    pub jj_op_head: Option<String>,
}

/// Fail-closed error returned by [`observe_checkout_head`] and
/// [`observe_checkout_head_rev`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VcsWatchError {
    NotARepository { checkout: String },
    Io { path: String, detail: String },
    FileTooLarge { path: String, max_bytes: usize },
    InvalidUtf8 { path: String },
    SymlinkRejected { path: String },
    InvalidPointer { path: String, detail: String },
    InvalidRef { raw: String, detail: String },
    UnresolvedRef { ref_name: String },
    SymrefDepthExceeded { max_depth: usize },
    InvalidRevision { raw: String, detail: String },
    TooManyJjOpHeads { max_entries: usize },
    NoJjOpHeads { path: String },
}

impl std::fmt::Display for VcsWatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotARepository { checkout } => {
                write!(f, "checkout `{checkout}` contains neither `.git` nor `.jj`")
            }
            Self::Io { path, detail } => write!(f, "failed to read VCS path `{path}`: {detail}"),
            Self::FileTooLarge { path, max_bytes } => {
                write!(f, "VCS file `{path}` exceeds hard cap of {max_bytes} bytes")
            }
            Self::InvalidUtf8 { path } => write!(f, "VCS file `{path}` is not valid UTF-8"),
            Self::SymlinkRejected { path } => {
                write!(f, "refusing symlink VCS control/ref path `{path}`")
            }
            Self::InvalidPointer { path, detail } => {
                write!(f, "invalid VCS pointer in `{path}`: {detail}")
            }
            Self::InvalidRef { raw, detail } => {
                write!(f, "invalid Git ref `{raw}`: {detail}")
            }
            Self::UnresolvedRef { ref_name } => {
                write!(f, "unable to resolve Git ref `{ref_name}`")
            }
            Self::SymrefDepthExceeded { max_depth } => {
                write!(f, "symbolic ref depth exceeded cap ({max_depth})")
            }
            Self::InvalidRevision { raw, detail } => {
                write!(f, "invalid VCS revision `{raw}`: {detail}")
            }
            Self::TooManyJjOpHeads { max_entries } => {
                write!(
                    f,
                    "jj op_heads directory exceeds hard cap ({max_entries} entries)"
                )
            }
            Self::NoJjOpHeads { path } => {
                write!(f, "no valid jj op_heads entries found in `{path}`")
            }
        }
    }
}

impl std::error::Error for VcsWatchError {}

/// Observe the current VCS head revision of `checkout` without spawning
/// subprocesses or mutating any files.
///
/// # Errors
/// Fails closed with [`VcsWatchError`] on missing repository metadata,
/// oversized files, symlinks, path traversal refs, control bytes, or invalid
/// revision tokens.
pub fn observe_checkout_head_rev(checkout: &std::path::Path) -> Result<String, VcsWatchError> {
    observe_checkout_head(checkout).map(|observed| observed.rev)
}

/// Observe full read-only VCS head metadata (kind, validated revision,
/// optional symbolic ref, and optional `jj` op head) for `checkout`.
///
/// # Errors
/// Fails closed with [`VcsWatchError`] whenever VCS metadata is missing,
/// oversized, symlinked, malformed, or attempts path traversal.
pub fn observe_checkout_head(
    checkout: &std::path::Path,
) -> Result<ObservedCheckoutHead, VcsWatchError> {
    let dot_git = checkout.join(".git");
    let dot_jj = checkout.join(".jj");
    let has_git = std::fs::symlink_metadata(&dot_git).is_ok();
    let has_jj = std::fs::symlink_metadata(&dot_jj).is_ok();

    if has_git {
        let mut observed = observe_git_head(checkout, &dot_git)?;
        if has_jj {
            observed.kind = VcsCheckoutKind::JjColocatedGit;
            observed.jj_op_head = observe_jj_op_head(&dot_jj).ok();
            // In colocated `jj` + Git repositories, `.git/HEAD` is detached at `@-`
            // and does NOT move when `jj git fetch` or bookmark updates advance trunk
            // (`refs/heads/main` / `refs/remotes/origin/main`). Check trunk refs
            // read-only so trunk updates are never missed!
            if observed.symbolic_ref.is_none()
                && let Some((trunk_ref, trunk_rev)) =
                    resolve_colocated_jj_trunk_ref(checkout, &dot_git, &observed.rev)
            {
                observed.symbolic_ref = Some(trunk_ref);
                observed.rev = trunk_rev;
            }
        }
        return Ok(observed);
    }

    if has_jj {
        let op_head = observe_jj_op_head(&dot_jj)?;
        return Ok(ObservedCheckoutHead {
            kind: VcsCheckoutKind::JjOpHead,
            rev: op_head.clone(),
            symbolic_ref: None,
            jj_op_head: Some(op_head),
        });
    }

    Err(VcsWatchError::NotARepository {
        checkout: checkout.display().to_string(),
    })
}

fn resolve_colocated_jj_trunk_ref(
    checkout: &std::path::Path,
    dot_git: &std::path::Path,
    detached_head_rev: &str,
) -> Option<(String, String)> {
    let (git_dir, is_worktree) = resolve_git_dir_from_dot_git(checkout, dot_git).ok()?;
    let common_dir = resolve_git_common_dir(&git_dir, is_worktree).ok()?;
    let candidates = [
        "refs/heads/main",
        "refs/remotes/origin/main",
        "refs/heads/master",
        "refs/remotes/origin/master",
    ];
    let mut first_present: Option<(String, String)> = None;
    for candidate in candidates {
        let Ok(resolved_rev) = resolve_git_ref_to_commit(&git_dir, &common_dir, candidate) else {
            continue;
        };
        if resolved_rev != detached_head_rev {
            return Some((candidate.to_owned(), resolved_rev));
        }
        if first_present.is_none() {
            first_present = Some((candidate.to_owned(), resolved_rev));
        }
    }
    first_present
}

fn resolve_git_ref_to_commit(
    git_dir: &std::path::Path,
    common_dir: &std::path::Path,
    ref_name: &str,
) -> Result<String, VcsWatchError> {
    let mut current = resolve_git_ref_value(git_dir, common_dir, ref_name)?;
    for _depth in 0..=MAX_SYMREF_DEPTH {
        if let Some(ref_rest) = current.strip_prefix("ref:") {
            let next_ref = validate_git_ref_name(ref_rest.trim_matches([' ', '\t']))?;
            current = resolve_git_ref_value(git_dir, common_dir, next_ref)?;
            continue;
        }
        let valid = validate_vcs_rev(&current)?;
        return Ok(valid.to_owned());
    }
    Err(VcsWatchError::SymrefDepthExceeded {
        max_depth: MAX_SYMREF_DEPTH,
    })
}

fn resolve_git_dir_from_dot_git(
    checkout: &std::path::Path,
    dot_git: &std::path::Path,
) -> Result<(std::path::PathBuf, bool), VcsWatchError> {
    let meta = std::fs::symlink_metadata(dot_git).map_err(|error| VcsWatchError::Io {
        path: dot_git.display().to_string(),
        detail: error.to_string(),
    })?;
    if meta.file_type().is_symlink() {
        return Err(VcsWatchError::SymlinkRejected {
            path: dot_git.display().to_string(),
        });
    }

    if meta.is_dir() {
        Ok((dot_git.to_path_buf(), false))
    } else if meta.is_file() {
        let raw = read_bounded_utf8(dot_git, MAX_VCS_CONTROL_FILE_BYTES, true)?;
        let line = parse_single_line(&raw, dot_git)?;
        let Some(rest) = line.strip_prefix("gitdir:") else {
            return Err(VcsWatchError::InvalidPointer {
                path: dot_git.display().to_string(),
                detail: "expected `gitdir: <path>` prefix".to_owned(),
            });
        };
        let target = rest.trim_matches([' ', '\t']);
        if target.is_empty() || contains_control_bytes(target) {
            return Err(VcsWatchError::InvalidPointer {
                path: dot_git.display().to_string(),
                detail: "empty or control-byte gitdir target".to_owned(),
            });
        }
        let candidate = std::path::Path::new(target);
        let resolved = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            checkout.join(candidate)
        };
        let target_meta =
            std::fs::symlink_metadata(&resolved).map_err(|error| VcsWatchError::Io {
                path: resolved.display().to_string(),
                detail: error.to_string(),
            })?;
        if target_meta.file_type().is_symlink() {
            return Err(VcsWatchError::SymlinkRejected {
                path: resolved.display().to_string(),
            });
        }
        if !target_meta.is_dir() {
            return Err(VcsWatchError::InvalidPointer {
                path: dot_git.display().to_string(),
                detail: "gitdir target is not a directory".to_owned(),
            });
        }
        Ok((resolved, true))
    } else {
        Err(VcsWatchError::InvalidPointer {
            path: dot_git.display().to_string(),
            detail: "`.git` must be a directory or regular gitdir file".to_owned(),
        })
    }
}

fn observe_git_head(
    checkout: &std::path::Path,
    dot_git: &std::path::Path,
) -> Result<ObservedCheckoutHead, VcsWatchError> {
    let (git_dir, is_worktree) = resolve_git_dir_from_dot_git(checkout, dot_git)?;

    let common_dir = resolve_git_common_dir(&git_dir, is_worktree)?;
    let head_path = git_dir.join("HEAD");
    let raw_head = read_bounded_utf8(&head_path, MAX_VCS_CONTROL_FILE_BYTES, true)?;
    let mut current_line = parse_single_line(&raw_head, &head_path)?.to_owned();
    let mut first_symbolic_ref: Option<String> = None;

    for _depth in 0..=MAX_SYMREF_DEPTH {
        if let Some(ref_rest) = current_line.strip_prefix("ref:") {
            let ref_name = validate_git_ref_name(ref_rest.trim_matches([' ', '\t']))?;
            if first_symbolic_ref.is_none() {
                first_symbolic_ref = Some(ref_name.to_owned());
            }
            current_line = resolve_git_ref_value(&git_dir, &common_dir, ref_name)?;
            continue;
        }
        let rev = validate_vcs_rev(&current_line)?;
        return Ok(ObservedCheckoutHead {
            kind: if is_worktree {
                VcsCheckoutKind::GitWorktree
            } else {
                VcsCheckoutKind::Git
            },
            rev: rev.to_owned(),
            symbolic_ref: first_symbolic_ref,
            jj_op_head: None,
        });
    }

    Err(VcsWatchError::SymrefDepthExceeded {
        max_depth: MAX_SYMREF_DEPTH,
    })
}

fn resolve_git_common_dir(
    git_dir: &std::path::Path,
    is_worktree: bool,
) -> Result<std::path::PathBuf, VcsWatchError> {
    if !is_worktree {
        return Ok(git_dir.to_path_buf());
    }
    let commondir_path = git_dir.join("commondir");
    match std::fs::symlink_metadata(&commondir_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(VcsWatchError::SymlinkRejected {
                    path: commondir_path.display().to_string(),
                });
            }
            if !meta.is_file() {
                return Err(VcsWatchError::InvalidPointer {
                    path: commondir_path.display().to_string(),
                    detail: "`commondir` must be a regular file".to_owned(),
                });
            }
            let raw = read_bounded_utf8(&commondir_path, MAX_VCS_CONTROL_FILE_BYTES, true)?;
            let target = parse_single_line(&raw, &commondir_path)?.trim_matches([' ', '\t']);
            if target.is_empty() || contains_control_bytes(target) {
                return Err(VcsWatchError::InvalidPointer {
                    path: commondir_path.display().to_string(),
                    detail: "empty or control-byte commondir target".to_owned(),
                });
            }
            let candidate = std::path::Path::new(target);
            let resolved = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                git_dir.join(candidate)
            };
            let target_meta =
                std::fs::symlink_metadata(&resolved).map_err(|error| VcsWatchError::Io {
                    path: resolved.display().to_string(),
                    detail: error.to_string(),
                })?;
            if target_meta.file_type().is_symlink() {
                return Err(VcsWatchError::SymlinkRejected {
                    path: resolved.display().to_string(),
                });
            }
            if !target_meta.is_dir() {
                return Err(VcsWatchError::InvalidPointer {
                    path: commondir_path.display().to_string(),
                    detail: "commondir target is not a directory".to_owned(),
                });
            }
            Ok(resolved)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(git_dir.to_path_buf()),
        Err(error) => Err(VcsWatchError::Io {
            path: commondir_path.display().to_string(),
            detail: error.to_string(),
        }),
    }
}

fn resolve_git_ref_value(
    git_dir: &std::path::Path,
    common_dir: &std::path::Path,
    ref_name: &str,
) -> Result<String, VcsWatchError> {
    let mut search_roots = vec![git_dir];
    if common_dir != git_dir {
        search_roots.push(common_dir);
    }

    for root in &search_roots {
        let loose_path = join_validated_ref_path(root, ref_name);
        match std::fs::symlink_metadata(&loose_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(VcsWatchError::SymlinkRejected {
                        path: loose_path.display().to_string(),
                    });
                }
                if meta.is_file() {
                    let raw = read_bounded_utf8(&loose_path, MAX_VCS_CONTROL_FILE_BYTES, true)?;
                    return Ok(parse_single_line(&raw, &loose_path)?.to_owned());
                }
                return Err(VcsWatchError::InvalidRef {
                    raw: ref_name.to_owned(),
                    detail: "ref target is not a regular file".to_owned(),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(VcsWatchError::Io {
                    path: loose_path.display().to_string(),
                    detail: error.to_string(),
                });
            }
        }
    }

    for root in &search_roots {
        let packed_path = root.join("packed-refs");
        match std::fs::symlink_metadata(&packed_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(VcsWatchError::SymlinkRejected {
                        path: packed_path.display().to_string(),
                    });
                }
                if !meta.is_file() {
                    return Err(VcsWatchError::InvalidPointer {
                        path: packed_path.display().to_string(),
                        detail: "`packed-refs` must be a regular file".to_owned(),
                    });
                }
                let raw = read_bounded_utf8(&packed_path, MAX_PACKED_REFS_BYTES, true)?;
                if let Some(sha) = lookup_packed_ref(&raw, ref_name)? {
                    return Ok(sha);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(VcsWatchError::Io {
                    path: packed_path.display().to_string(),
                    detail: error.to_string(),
                });
            }
        }
    }

    Err(VcsWatchError::UnresolvedRef {
        ref_name: ref_name.to_owned(),
    })
}

fn lookup_packed_ref(contents: &str, target_ref: &str) -> Result<Option<String>, VcsWatchError> {
    for raw_line in contents.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        let Some((sha, ref_name)) = line.split_once(' ') else {
            continue;
        };
        if ref_name == target_ref {
            let valid = validate_vcs_rev(sha)?;
            return Ok(Some(valid.to_owned()));
        }
    }
    Ok(None)
}

fn observe_jj_op_head(dot_jj: &std::path::Path) -> Result<String, VcsWatchError> {
    let jj_meta = std::fs::symlink_metadata(dot_jj).map_err(|error| VcsWatchError::Io {
        path: dot_jj.display().to_string(),
        detail: error.to_string(),
    })?;
    if jj_meta.file_type().is_symlink() {
        return Err(VcsWatchError::SymlinkRejected {
            path: dot_jj.display().to_string(),
        });
    }
    if !jj_meta.is_dir() {
        return Err(VcsWatchError::InvalidPointer {
            path: dot_jj.display().to_string(),
            detail: "`.jj` must be a directory".to_owned(),
        });
    }

    let repo_entry = dot_jj.join("repo");
    let repo_meta = std::fs::symlink_metadata(&repo_entry).map_err(|error| VcsWatchError::Io {
        path: repo_entry.display().to_string(),
        detail: error.to_string(),
    })?;
    if repo_meta.file_type().is_symlink() {
        return Err(VcsWatchError::SymlinkRejected {
            path: repo_entry.display().to_string(),
        });
    }
    let repo_dir = if repo_meta.is_dir() {
        repo_entry
    } else if repo_meta.is_file() {
        let raw = read_bounded_utf8(&repo_entry, MAX_VCS_CONTROL_FILE_BYTES, true)?;
        let target = parse_single_line(&raw, &repo_entry)?.trim_matches([' ', '\t']);
        if target.is_empty() || contains_control_bytes(target) {
            return Err(VcsWatchError::InvalidPointer {
                path: repo_entry.display().to_string(),
                detail: "empty or control-byte `.jj/repo` pointer".to_owned(),
            });
        }
        let candidate = std::path::Path::new(target);
        let resolved = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            dot_jj.join(candidate)
        };
        let resolved_meta =
            std::fs::symlink_metadata(&resolved).map_err(|error| VcsWatchError::Io {
                path: resolved.display().to_string(),
                detail: error.to_string(),
            })?;
        if resolved_meta.file_type().is_symlink() {
            return Err(VcsWatchError::SymlinkRejected {
                path: resolved.display().to_string(),
            });
        }
        if !resolved_meta.is_dir() {
            return Err(VcsWatchError::InvalidPointer {
                path: repo_entry.display().to_string(),
                detail: "`.jj/repo` pointer target is not a directory".to_owned(),
            });
        }
        resolved
    } else {
        return Err(VcsWatchError::InvalidPointer {
            path: repo_entry.display().to_string(),
            detail: "`.jj/repo` must be a directory or regular pointer file".to_owned(),
        });
    };

    let heads_dir = repo_dir.join("op_heads").join("heads");
    let heads_meta = std::fs::symlink_metadata(&heads_dir).map_err(|error| VcsWatchError::Io {
        path: heads_dir.display().to_string(),
        detail: error.to_string(),
    })?;
    if heads_meta.file_type().is_symlink() {
        return Err(VcsWatchError::SymlinkRejected {
            path: heads_dir.display().to_string(),
        });
    }
    if !heads_meta.is_dir() {
        return Err(VcsWatchError::NoJjOpHeads {
            path: heads_dir.display().to_string(),
        });
    }

    let entries = std::fs::read_dir(&heads_dir).map_err(|error| VcsWatchError::Io {
        path: heads_dir.display().to_string(),
        detail: error.to_string(),
    })?;
    let mut observed_heads: Vec<(std::time::SystemTime, String)> = Vec::new();
    let mut scanned = 0usize;
    for entry_res in entries {
        scanned = scanned.saturating_add(1);
        if scanned > MAX_JJ_OP_HEADS_ENTRIES {
            return Err(VcsWatchError::TooManyJjOpHeads {
                max_entries: MAX_JJ_OP_HEADS_ENTRIES,
            });
        }
        let entry = entry_res.map_err(|error| VcsWatchError::Io {
            path: heads_dir.display().to_string(),
            detail: error.to_string(),
        })?;
        let file_type = entry.file_type().map_err(|error| VcsWatchError::Io {
            path: entry.path().display().to_string(),
            detail: error.to_string(),
        })?;
        if file_type.is_symlink() {
            return Err(VcsWatchError::SymlinkRejected {
                path: entry.path().display().to_string(),
            });
        }
        if !file_type.is_file() {
            return Err(VcsWatchError::InvalidRevision {
                raw: entry.file_name().to_string_lossy().into_owned(),
                detail: "jj op_head entry must be a regular file".to_owned(),
            });
        }
        let raw_name = entry
            .file_name()
            .into_string()
            .map_err(|_| VcsWatchError::InvalidUtf8 {
                path: entry.path().display().to_string(),
            })?;
        let valid = validate_vcs_rev(&raw_name)?;
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        observed_heads.push((modified, valid.to_owned()));
    }

    observed_heads.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    observed_heads
        .pop()
        .map(|(_, rev)| rev)
        .ok_or_else(|| VcsWatchError::NoJjOpHeads {
            path: heads_dir.display().to_string(),
        })
}

fn join_validated_ref_path(root: &std::path::Path, ref_name: &str) -> std::path::PathBuf {
    let mut path = root.to_path_buf();
    for segment in ref_name.split('/') {
        path.push(segment);
    }
    path
}

fn read_bounded_utf8(
    path: &std::path::Path,
    max_bytes: usize,
    reject_symlink: bool,
) -> Result<String, VcsWatchError> {
    if reject_symlink {
        let sym_meta = std::fs::symlink_metadata(path).map_err(|error| VcsWatchError::Io {
            path: path.display().to_string(),
            detail: error.to_string(),
        })?;
        if sym_meta.file_type().is_symlink() {
            return Err(VcsWatchError::SymlinkRejected {
                path: path.display().to_string(),
            });
        }
        if !sym_meta.is_file() {
            return Err(VcsWatchError::Io {
                path: path.display().to_string(),
                detail: "path is not a regular file".to_owned(),
            });
        }
        if sym_meta.len() > max_bytes as u64 {
            return Err(VcsWatchError::FileTooLarge {
                path: path.display().to_string(),
                max_bytes,
            });
        }
    }

    let file = std::fs::File::open(path).map_err(|error| VcsWatchError::Io {
        path: path.display().to_string(),
        detail: error.to_string(),
    })?;
    let meta = file.metadata().map_err(|error| VcsWatchError::Io {
        path: path.display().to_string(),
        detail: error.to_string(),
    })?;
    if !meta.is_file() {
        return Err(VcsWatchError::Io {
            path: path.display().to_string(),
            detail: "path is not a regular file".to_owned(),
        });
    }
    if meta.len() > max_bytes as u64 {
        return Err(VcsWatchError::FileTooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    }

    let mut buffer = Vec::new();
    let read_limit = (max_bytes as u64).saturating_add(1);
    file.take(read_limit)
        .read_to_end(&mut buffer)
        .map_err(|error| VcsWatchError::Io {
            path: path.display().to_string(),
            detail: error.to_string(),
        })?;
    if buffer.len() > max_bytes {
        return Err(VcsWatchError::FileTooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    }
    String::from_utf8(buffer).map_err(|_| VcsWatchError::InvalidUtf8 {
        path: path.display().to_string(),
    })
}

fn parse_single_line<'a>(raw: &'a str, path: &std::path::Path) -> Result<&'a str, VcsWatchError> {
    let trimmed = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw);
    if trimmed.is_empty() || contains_control_bytes(trimmed) {
        return Err(VcsWatchError::InvalidPointer {
            path: path.display().to_string(),
            detail: "expected a single non-empty line without control bytes".to_owned(),
        });
    }
    Ok(trimmed)
}

fn contains_control_bytes(value: &str) -> bool {
    value.bytes().any(|byte| byte < 0x20 || byte == 0x7f)
}

/// Strictly validate a Git symbolic ref target (e.g. `refs/heads/main`).
///
/// Rejects path traversal (`..`), absolute paths, backslashes, control bytes,
/// whitespace, `.lock` suffixes, and refs outside `refs/`.
pub fn validate_git_ref_name(raw: &str) -> Result<&str, VcsWatchError> {
    if raw.is_empty() || raw.len() > MAX_VCS_REF_NAME_BYTES {
        return Err(VcsWatchError::InvalidRef {
            raw: sanitize_for_error(raw),
            detail: format!("ref length must be 1..={MAX_VCS_REF_NAME_BYTES} bytes"),
        });
    }
    if !raw.starts_with("refs/") {
        return Err(VcsWatchError::InvalidRef {
            raw: sanitize_for_error(raw),
            detail: "symbolic ref must start with `refs/`".to_owned(),
        });
    }
    if raw.contains("..")
        || raw.contains("//")
        || raw.contains('\\')
        || raw.contains("@{")
        || raw.bytes().any(|byte| {
            !(0x21..=0x7e).contains(&byte)
                || matches!(byte, b':' | b'?' | b'*' | b'[' | b'~' | b'^')
        })
    {
        return Err(VcsWatchError::InvalidRef {
            raw: sanitize_for_error(raw),
            detail: "symbolic ref contains forbidden characters or path traversal".to_owned(),
        });
    }
    let mut segment_count = 0usize;
    for segment in raw.split('/') {
        segment_count = segment_count.saturating_add(1);
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.starts_with('.')
            || segment.ends_with('.')
            || segment.ends_with(".lock")
        {
            return Err(VcsWatchError::InvalidRef {
                raw: sanitize_for_error(raw),
                detail: "symbolic ref contains invalid path segment".to_owned(),
            });
        }
    }
    if segment_count < 2 {
        return Err(VcsWatchError::InvalidRef {
            raw: sanitize_for_error(raw),
            detail: "symbolic ref must include at least two path segments".to_owned(),
        });
    }
    Ok(raw)
}

/// Strictly validate an extracted VCS commit/operation revision token.
///
/// Requires a bounded ASCII hexadecimal token (`MIN_VCS_HEX_REV_BYTES..=MAX_VCS_REV_BYTES`),
/// rejecting empty strings, path traversal, whitespace, and control bytes.
pub fn validate_vcs_rev(raw: &str) -> Result<&str, VcsWatchError> {
    if raw.len() < MIN_VCS_HEX_REV_BYTES || raw.len() > MAX_VCS_REV_BYTES {
        return Err(VcsWatchError::InvalidRevision {
            raw: sanitize_for_error(raw),
            detail: format!(
                "revision must be {MIN_VCS_HEX_REV_BYTES}..={MAX_VCS_REV_BYTES} ASCII hex characters"
            ),
        });
    }
    if !raw.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(VcsWatchError::InvalidRevision {
            raw: sanitize_for_error(raw),
            detail: "revision must contain only ASCII hex digits".to_owned(),
        });
    }
    Ok(raw)
}

fn sanitize_for_error(raw: &str) -> String {
    const MAX_PREVIEW_BYTES: usize = 64;
    let mut out = String::new();
    for ch in raw.chars() {
        let safe = if ch.is_ascii_graphic() || ch == ' ' {
            ch
        } else {
            '?'
        };
        if out.len().saturating_add(safe.len_utf8()) > MAX_PREVIEW_BYTES {
            out.push_str("...");
            break;
        }
        out.push(safe);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_VCS_CONTROL_FILE_BYTES, VcsCheckoutKind, VcsWatchError, observe_checkout_head,
        observe_checkout_head_rev,
    };

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    #[test]
    fn observes_standard_git_symbolic_ref_packed_ref_and_detached_head() -> TestResult {
        let dir = tempfile::tempdir()?;
        let git_dir = dir.path().join(".git");
        std::fs::create_dir_all(git_dir.join("refs/heads"))?;
        let sha1 = "0123456789abcdef0123456789abcdef01234567";
        let sha2 = "fedcba9876543210fedcba9876543210fedcba98";
        let sha3 = "abcdef0123456789abcdef0123456789abcdef01";

        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
        std::fs::write(git_dir.join("refs/heads/main"), format!("{sha1}\n"))?;

        let obs1 = observe_checkout_head(dir.path())?;
        assert_eq!(obs1.kind, VcsCheckoutKind::Git);
        assert_eq!(obs1.rev, sha1);
        assert_eq!(obs1.symbolic_ref.as_deref(), Some("refs/heads/main"));
        assert_eq!(observe_checkout_head_rev(dir.path())?, sha1);

        // Remove loose ref and verify packed-refs fallback resolves cleanly.
        std::fs::remove_file(git_dir.join("refs/heads/main"))?;
        std::fs::write(
            git_dir.join("packed-refs"),
            format!("# pack-refs with: peeled\n{sha2} refs/heads/main\n^{sha1}\n"),
        )?;
        let obs2 = observe_checkout_head(dir.path())?;
        assert_eq!(obs2.rev, sha2);

        // Detached HEAD commit SHA resolves cleanly.
        std::fs::write(git_dir.join("HEAD"), format!("{sha3}\n"))?;
        let obs3 = observe_checkout_head(dir.path())?;
        assert_eq!(obs3.kind, VcsCheckoutKind::Git);
        assert_eq!(obs3.rev, sha3);
        assert!(obs3.symbolic_ref.is_none());
        Ok(())
    }

    #[test]
    fn observes_git_worktree_pointer_with_commondir() -> TestResult {
        let dir = tempfile::tempdir()?;
        let common_git = dir.path().join("repo/.git");
        let worktree_git = common_git.join("worktrees/wave32");
        let checkout = dir.path().join("worktree-checkout");
        std::fs::create_dir_all(common_git.join("refs/heads/wave32"))?;
        std::fs::create_dir_all(&worktree_git)?;
        std::fs::create_dir_all(&checkout)?;

        let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        std::fs::write(
            checkout.join(".git"),
            format!("gitdir: {}\n", worktree_git.display()),
        )?;
        std::fs::write(worktree_git.join("commondir"), "../..\n")?;
        std::fs::write(worktree_git.join("HEAD"), "ref: refs/heads/wave32/test\n")?;
        std::fs::write(
            common_git.join("refs/heads/wave32/test"),
            format!("{sha}\n"),
        )?;

        let obs = observe_checkout_head(&checkout)?;
        assert_eq!(obs.kind, VcsCheckoutKind::GitWorktree);
        assert_eq!(obs.rev, sha);
        assert_eq!(obs.symbolic_ref.as_deref(), Some("refs/heads/wave32/test"));
        Ok(())
    }

    #[test]
    fn observes_colocated_jj_git_and_pure_jj_op_head_checkouts() -> TestResult {
        let dir = tempfile::tempdir()?;
        let colocated = dir.path().join("colocated");
        std::fs::create_dir_all(colocated.join(".git/refs/heads"))?;
        std::fs::create_dir_all(colocated.join(".jj/repo/op_heads/heads"))?;

        let git_sha = "1111222233334444555566667777888899990000";
        let jj_op = "00f53c477a9dabc8863a68acaa8b473c975ee69dddbfeaab6634649a40abb6bf058d5f154b57dd457f6da8e5ceb869e17d8491c02ea19559ab773f662eb45273";
        std::fs::write(colocated.join(".git/HEAD"), format!("{git_sha}\n"))?;
        std::fs::write(colocated.join(".jj/repo/op_heads/heads").join(jj_op), b"")?;

        let coloc_obs = observe_checkout_head(&colocated)?;
        assert_eq!(coloc_obs.kind, VcsCheckoutKind::JjColocatedGit);
        assert_eq!(coloc_obs.rev, git_sha);
        assert_eq!(coloc_obs.jj_op_head.as_deref(), Some(jj_op));

        // Pure jj checkout without `.git` reads op_heads cleanly.
        let pure_jj = dir.path().join("pure-jj");
        std::fs::create_dir_all(pure_jj.join(".jj/repo/op_heads/heads"))?;
        std::fs::write(pure_jj.join(".jj/repo/op_heads/heads").join(jj_op), b"")?;

        let jj_obs = observe_checkout_head(&pure_jj)?;
        assert_eq!(jj_obs.kind, VcsCheckoutKind::JjOpHead);
        assert_eq!(jj_obs.rev, jj_op);
        assert_eq!(jj_obs.jj_op_head.as_deref(), Some(jj_op));
        Ok(())
    }

    #[test]
    fn colocated_jj_detects_trunk_updates_when_git_head_stays_detached_at_parent() -> TestResult {
        let dir = tempfile::tempdir()?;
        let colocated = dir.path().join("colocated-trunk");
        std::fs::create_dir_all(colocated.join(".git/refs/heads"))?;
        std::fs::create_dir_all(colocated.join(".git/refs/remotes/origin"))?;
        std::fs::create_dir_all(colocated.join(".jj/repo/op_heads/heads"))?;

        let detached_parent = "1111111111111111111111111111111111111111";
        let main_rev1 = "2222222222222222222222222222222222222222";
        let origin_main_rev2 = "3333333333333333333333333333333333333333";
        let jj_op = "00f53c477a9dabc8863a68acaa8b473c975ee69dddbfeaab6634649a40abb6bf058d5f154b57dd457f6da8e5ceb869e17d8491c02ea19559ab773f662eb45273";

        // `.git/HEAD` stays detached at `@-` (detached_parent) while `refs/heads/main` advances.
        std::fs::write(colocated.join(".git/HEAD"), format!("{detached_parent}\n"))?;
        std::fs::write(colocated.join(".jj/repo/op_heads/heads").join(jj_op), b"")?;
        std::fs::write(
            colocated.join(".git/refs/heads/main"),
            format!("{main_rev1}\n"),
        )?;

        let obs1 = observe_checkout_head(&colocated)?;
        assert_eq!(obs1.kind, VcsCheckoutKind::JjColocatedGit);
        assert_eq!(obs1.rev, main_rev1);
        assert_eq!(obs1.symbolic_ref.as_deref(), Some("refs/heads/main"));

        // If `refs/heads/main` matches detached HEAD while `refs/remotes/origin/main` moved ahead
        // via `jj git fetch`, observe `refs/remotes/origin/main` cleanly.
        std::fs::write(
            colocated.join(".git/refs/heads/main"),
            format!("{detached_parent}\n"),
        )?;
        std::fs::write(
            colocated.join(".git/refs/remotes/origin/main"),
            format!("{origin_main_rev2}\n"),
        )?;
        let obs2 = observe_checkout_head(&colocated)?;
        assert_eq!(obs2.kind, VcsCheckoutKind::JjColocatedGit);
        assert_eq!(obs2.rev, origin_main_rev2);
        assert_eq!(
            obs2.symbolic_ref.as_deref(),
            Some("refs/remotes/origin/main")
        );
        Ok(())
    }

    #[test]
    fn rejects_traversal_refs_oversized_head_and_control_bytes_fail_closed() -> TestResult {
        let dir = tempfile::tempdir()?;
        let git_dir = dir.path().join(".git");
        std::fs::create_dir_all(&git_dir)?;

        // 1. Path traversal in symbolic ref fails closed.
        std::fs::write(git_dir.join("HEAD"), "ref: ../../etc/passwd\n")?;
        let traversal_err = observe_checkout_head_rev(dir.path());
        assert!(matches!(
            traversal_err,
            Err(VcsWatchError::InvalidRef { .. })
        ));

        // 2. Traversal embedded inside refs/ also fails closed.
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/../../etc/passwd\n")?;
        let nested_traversal_err = observe_checkout_head_rev(dir.path());
        assert!(matches!(
            nested_traversal_err,
            Err(VcsWatchError::InvalidRef { .. })
        ));

        // 3. Oversized HEAD file fails closed without loading unbounded bytes.
        let oversized = "a".repeat(MAX_VCS_CONTROL_FILE_BYTES + 128);
        std::fs::write(git_dir.join("HEAD"), oversized)?;
        let oversized_err = observe_checkout_head_rev(dir.path());
        assert!(matches!(
            oversized_err,
            Err(VcsWatchError::FileTooLarge { .. })
        ));

        // 4. Control bytes / multi-line HEAD fails closed.
        std::fs::write(
            git_dir.join("HEAD"),
            "0123456789abcdef0123456789abcdef01234567\nextra-line\n",
        )?;
        let control_err = observe_checkout_head_rev(dir.path());
        assert!(matches!(
            control_err,
            Err(VcsWatchError::InvalidPointer { .. })
        ));

        // 5. Non-hex revision token fails closed.
        std::fs::write(git_dir.join("HEAD"), "not-a-valid-hex-sha!!\n")?;
        let invalid_rev_err = observe_checkout_head_rev(dir.path());
        assert!(matches!(
            invalid_rev_err,
            Err(VcsWatchError::InvalidRevision { .. })
        ));

        Ok(())
    }
}
