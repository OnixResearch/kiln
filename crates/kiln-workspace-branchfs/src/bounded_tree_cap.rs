//! Audited bounded filesystem tree containment capability (`bounded_tree_cap`).
//!
//! Unifies `cap-root-core` lexical admission with component-wise no-symlink
//! traversal and atomic `O_NOFOLLOW` leaf opening in 100% safe Rust
//! (`#![forbid(unsafe_code)]`).
//!
//! ## Architectural Boundary Note on Linux `openat2`
//!
//! Root `Cargo.toml` enforces `[workspace.lints.rust] unsafe_code = "forbid"`,
//! which precludes invoking the raw Linux `SYS_openat2` (`RESOLVE_IN_ROOT |
//! RESOLVE_NO_SYMLINKS`) syscall directly inside this workspace. This module
//! therefore enforces the strongest safe-Rust equivalent:
//! 1. Anchored canonical directory root verification (rejecting symlink roots).
//! 2. `cap-root-core` lexical admission rejecting absolute paths, platform
//!    prefixes, empty paths, and `..` (`ParentDir`) components.
//! 3. Strict rejection of NUL, control chars, backslashes, and Unicode
//!    whitespace / invisible format / bidi characters (`\u{00A0}`, `\u{200B}`,
//!    `\u{FEFF}`, etc.).
//! 4. Component-by-component `fs::symlink_metadata` walk rejecting any
//!    intermediate or terminal symlink (including dangling symlinks) with
//!    `ELOOP`-equivalent [`BoundedTreeError::SymlinkEncountered`].
//! 5. Kernel `O_NOFOLLOW` leaf opening via `OpenOptionsExt::custom_flags` on
//!    Unix targets plus post-open metadata and canonical-prefix verification.
//!
//! A future external audited `bounded-tree-cap` syscall crate (outside Kiln's
//! `unsafe_code = "forbid"` workspace) can drop directly behind this exact API
//! surface to swap the component walk for kernel-atomic `openat2`.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use cap_root_core::{AdmissionMode, RootRelativePath};

#[cfg(all(unix, target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
const OS_O_NOFOLLOW: i32 = 0o100_000;

#[cfg(all(
    unix,
    target_os = "linux",
    not(any(target_arch = "aarch64", target_arch = "arm"))
))]
const OS_O_NOFOLLOW: i32 = 0o400_000;

#[cfg(all(unix, any(target_os = "macos", target_os = "freebsd", target_os = "openbsd")))]
const OS_O_NOFOLLOW: i32 = 0x0100;

/// Typed fail-closed containment error emitted by [`BoundedTreeRoot`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BoundedTreeError {
    /// Root path failed validation or was not a real non-symlink directory.
    InvalidRoot { path: String, reason: String },
    /// Candidate relative path contained NUL, control, backslash, or Unicode format/whitespace chars.
    InvalidCharacters { path: String },
    /// Candidate relative path failed `cap-root-core` lexical admission (empty, absolute, `..`).
    LexicalEscape { path: String, class: &'static str },
    /// A symlink (intermediate, terminal, or dangling) was encountered (`ELOOP` semantics).
    SymlinkEncountered { path: String },
    /// Resolved path escaped the anchored canonical capability root.
    RootEscape { path: String },
    /// File exceeded caller's maximum read byte bound.
    FileTooLarge { path: String, max_bytes: usize },
    /// Target exists but is not a regular file / directory as required.
    UnexpectedEntryKind { path: String, expected: &'static str },
    /// Underlying OS I/O error.
    Io { path: String, detail: String },
}

impl BoundedTreeError {
    /// Stable machine-readable diagnostic code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidRoot { .. } => "bounded_tree_invalid_root",
            Self::InvalidCharacters { .. } => "bounded_tree_invalid_chars",
            Self::LexicalEscape { .. } => "bounded_tree_lexical_escape",
            Self::SymlinkEncountered { .. } => "bounded_tree_symlink_eloop",
            Self::RootEscape { .. } => "bounded_tree_root_escape",
            Self::FileTooLarge { .. } => "bounded_tree_file_too_large",
            Self::UnexpectedEntryKind { .. } => "bounded_tree_unexpected_kind",
            Self::Io { .. } => "bounded_tree_io_error",
        }
    }
}

impl fmt::Display for BoundedTreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRoot { path, reason } => {
                write!(f, "invalid bounded-tree root '{path}': {reason}")
            }
            Self::InvalidCharacters { path } => write!(
                f,
                "path '{path}' contains forbidden NUL, control, backslash, or Unicode whitespace/format chars"
            ),
            Self::LexicalEscape { path, class } => {
                write!(f, "path '{path}' failed cap-root lexical admission ({class})")
            }
            Self::SymlinkEncountered { path } => {
                write!(f, "ELOOP: symlink traversal denied at '{path}'")
            }
            Self::RootEscape { path } => {
                write!(f, "path '{path}' resolves outside anchored capability root")
            }
            Self::FileTooLarge { path, max_bytes } => {
                write!(f, "file '{path}' exceeds {max_bytes}-byte read bound")
            }
            Self::UnexpectedEntryKind { path, expected } => {
                write!(f, "entry '{path}' is not a {expected}")
            }
            Self::Io { path, detail } => write!(f, "I/O error at '{path}': {detail}"),
        }
    }
}

impl std::error::Error for BoundedTreeError {}

/// Anchored capability handle confining all relative filesystem opens/reads/writes
/// beneath a verified real directory root without following any symlinks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoundedTreeRoot {
    canonical_root: PathBuf,
}

impl BoundedTreeRoot {
    /// Anchor a new [`BoundedTreeRoot`] at an existing real (non-symlink) directory.
    ///
    /// # Errors
    /// Fails closed if `root` is relative, contains `..` / NUL / control / Unicode format chars,
    /// does not exist, is a symlink, or is not a directory.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, BoundedTreeError> {
        let raw = root.as_ref();
        let display = raw.to_string_lossy().into_owned();
        if raw.as_os_str().is_empty() || !raw.is_absolute() {
            return Err(BoundedTreeError::InvalidRoot {
                path: display,
                reason: "root must be a non-empty absolute path".to_owned(),
            });
        }
        if has_forbidden_path_chars(raw) {
            return Err(BoundedTreeError::InvalidRoot {
                path: display,
                reason: "root contains forbidden NUL, control, or Unicode format chars".to_owned(),
            });
        }
        if raw
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(BoundedTreeError::InvalidRoot {
                path: display,
                reason: "root must not contain '..' traversal segments".to_owned(),
            });
        }
        let meta = fs::symlink_metadata(raw).map_err(|err| BoundedTreeError::InvalidRoot {
            path: display.clone(),
            reason: format!("cannot stat root: {err}"),
        })?;
        if meta.file_type().is_symlink() {
            return Err(BoundedTreeError::SymlinkEncountered { path: display });
        }
        if !meta.file_type().is_dir() {
            return Err(BoundedTreeError::InvalidRoot {
                path: display,
                reason: "root is not a directory".to_owned(),
            });
        }
        let canonical_root = fs::canonicalize(raw).map_err(|err| BoundedTreeError::InvalidRoot {
            path: display,
            reason: format!("cannot canonicalize root: {err}"),
        })?;
        Ok(Self { canonical_root })
    }

    /// Borrow the anchored canonical root directory path.
    #[must_use]
    pub fn root_path(&self) -> &Path {
        &self.canonical_root
    }

    /// Lexically admit `relative` via `cap-root-core` and walk every component
    /// from the anchored root verifying zero symlinks exist along the path.
    ///
    /// # Errors
    /// Returns [`BoundedTreeError`] on lexical escape, forbidden characters,
    /// any existing intermediate/terminal/dangling symlink, or root escape.
    pub fn resolve_no_symlinks(
        &self,
        relative: &str,
    ) -> Result<(RootRelativePath, PathBuf), BoundedTreeError> {
        if has_forbidden_str_chars(relative) {
            return Err(BoundedTreeError::InvalidCharacters {
                path: relative.to_owned(),
            });
        }
        let admitted =
            RootRelativePath::new(relative, AdmissionMode::NonEmptyRelative).map_err(|err| {
                BoundedTreeError::LexicalEscape {
                    path: relative.to_owned(),
                    class: err.class(),
                }
            })?;

        let mut cursor = self.canonical_root.clone();
        for component in admitted.as_path().components() {
            match component {
                Component::Normal(seg) => {
                    cursor.push(seg);
                    match fs::symlink_metadata(&cursor) {
                        Ok(meta) => {
                            if meta.file_type().is_symlink() {
                                return Err(BoundedTreeError::SymlinkEncountered {
                                    path: relative.to_owned(),
                                });
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                        Err(err) => {
                            return Err(BoundedTreeError::Io {
                                path: relative.to_owned(),
                                detail: err.to_string(),
                            });
                        }
                    }
                }
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(BoundedTreeError::LexicalEscape {
                        path: relative.to_owned(),
                        class: "disallowed-component",
                    });
                }
            }
        }

        // Verify deepest existing ancestor canonicalizes strictly inside `canonical_root`.
        let mut ancestor = cursor.as_path();
        loop {
            if fs::symlink_metadata(ancestor).is_ok() {
                let canon = fs::canonicalize(ancestor).map_err(|err| BoundedTreeError::Io {
                    path: relative.to_owned(),
                    detail: err.to_string(),
                })?;
                if !canon.starts_with(&self.canonical_root) {
                    return Err(BoundedTreeError::RootEscape {
                        path: relative.to_owned(),
                    });
                }
                break;
            }
            let Some(parent) = ancestor.parent() else {
                return Err(BoundedTreeError::RootEscape {
                    path: relative.to_owned(),
                });
            };
            ancestor = parent;
        }

        Ok((admitted, cursor))
    }

    /// Open an existing regular file strictly inside this tree with `O_NOFOLLOW`.
    ///
    /// # Errors
    /// Fails closed on lexical escapes, intermediate/leaf/dangling symlinks,
    /// non-regular files, or OS I/O errors.
    pub fn open_read_file(&self, relative: &str) -> Result<File, BoundedTreeError> {
        let (_, target) = self.resolve_no_symlinks(relative)?;
        let mut opts = OpenOptions::new();
        opts.read(true);
        apply_no_follow(&mut opts);
        let file = opts.open(&target).map_err(|err| map_open_error(relative, err))?;
        let meta = file.metadata().map_err(|err| BoundedTreeError::Io {
            path: relative.to_owned(),
            detail: err.to_string(),
        })?;
        if !meta.file_type().is_file() {
            return Err(BoundedTreeError::UnexpectedEntryKind {
                path: relative.to_owned(),
                expected: "regular file",
            });
        }
        Ok(file)
    }

    /// Read a contained regular file up to `max_bytes` fail-closed.
    ///
    /// # Errors
    /// Fails closed on containment errors, symlinks, non-files, or sizes > `max_bytes`.
    pub fn read_to_vec(&self, relative: &str, max_bytes: usize) -> Result<Vec<u8>, BoundedTreeError> {
        let file = self.open_read_file(relative)?;
        let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
        let mut buf = Vec::new();
        file.take(limit.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|err| BoundedTreeError::Io {
                path: relative.to_owned(),
                detail: err.to_string(),
            })?;
        if buf.len() > max_bytes {
            return Err(BoundedTreeError::FileTooLarge {
                path: relative.to_owned(),
                max_bytes,
            });
        }
        Ok(buf)
    }

    /// Create intermediate directories (refusing any symlink along the path) and
    /// write `bytes` to a contained regular file opened with `O_NOFOLLOW`.
    ///
    /// Dangling symlinks at `relative` are rejected fail-closed before creation.
    ///
    /// # Errors
    /// Fails closed on lexical escapes, any intermediate/dangling symlink, or I/O errors.
    pub fn write_confined_file(&self, relative: &str, bytes: &[u8]) -> Result<(), BoundedTreeError> {
        let (admitted, target) = self.resolve_no_symlinks(relative)?;
        if let Some(parent_rel) = admitted.parent() {
            let mut cur = self.canonical_root.clone();
            for component in parent_rel.components() {
                if let Component::Normal(seg) = component {
                    cur.push(seg);
                    match fs::symlink_metadata(&cur) {
                        Ok(meta) => {
                            if meta.file_type().is_symlink() {
                                return Err(BoundedTreeError::SymlinkEncountered {
                                    path: relative.to_owned(),
                                });
                            }
                            if !meta.file_type().is_dir() {
                                return Err(BoundedTreeError::UnexpectedEntryKind {
                                    path: relative.to_owned(),
                                    expected: "directory",
                                });
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::NotFound => {
                            fs::create_dir(&cur).map_err(|create_err| BoundedTreeError::Io {
                                path: relative.to_owned(),
                                detail: create_err.to_string(),
                            })?;
                        }
                        Err(err) => {
                            return Err(BoundedTreeError::Io {
                                path: relative.to_owned(),
                                detail: err.to_string(),
                            });
                        }
                    }
                }
            }
        }
        // Re-check terminal path immediately before open to reject dangling symlinks.
        if let Ok(meta) = fs::symlink_metadata(&target)
            && meta.file_type().is_symlink()
        {
            return Err(BoundedTreeError::SymlinkEncountered {
                path: relative.to_owned(),
            });
        }
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        apply_no_follow(&mut opts);
        let mut file = opts
            .open(&target)
            .map_err(|err| map_open_error(relative, err))?;
        file.write_all(bytes).map_err(|err| BoundedTreeError::Io {
            path: relative.to_owned(),
            detail: err.to_string(),
        })?;
        Ok(())
    }
}

#[cfg(unix)]
fn apply_no_follow(opts: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    opts.custom_flags(OS_O_NOFOLLOW);
}

#[cfg(not(unix))]
fn apply_no_follow(_opts: &mut OpenOptions) {}

fn map_open_error(relative: &str, err: io::Error) -> BoundedTreeError {
    if is_eloop(&err) {
        BoundedTreeError::SymlinkEncountered {
            path: relative.to_owned(),
        }
    } else {
        BoundedTreeError::Io {
            path: relative.to_owned(),
            detail: err.to_string(),
        }
    }
}

fn is_eloop(err: &io::Error) -> bool {
    #[cfg(target_os = "linux")]
    const ELOOP: i32 = 40;
    #[cfg(target_os = "macos")]
    const ELOOP: i32 = 62;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    const ELOOP: i32 = 40;

    err.raw_os_error() == Some(ELOOP)
}

pub(crate) fn is_forbidden_unicode_format_or_ws(ch: char) -> bool {
    if ch.is_whitespace() {
        return true;
    }
    matches!(
        ch,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

fn has_forbidden_str_chars(raw: &str) -> bool {
    raw.contains('\\')
        || raw
            .chars()
            .any(|ch| ch == '\0' || ch.is_control() || is_forbidden_unicode_format_or_ws(ch))
}

fn has_forbidden_path_chars(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.contains(&0) {
        return true;
    }
    if let Some(s) = path.to_str() {
        return s
            .chars()
            .any(|ch| ch == '\0' || ch.is_control() || is_forbidden_unicode_format_or_ws(ch));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    #[test]
    fn bounded_tree_root_opens_and_writes_contained_regular_files() -> TestResult {
        let dir = tempfile::tempdir()?;
        let root = BoundedTreeRoot::open(dir.path())?;

        root.write_confined_file("crates/alpha/hello.txt", b"safe-payload")?;
        let data = root.read_to_vec("crates/alpha/hello.txt", 1024)?;
        assert_eq!(data, b"safe-payload");

        // Enforce max_bytes read bound fail-closed.
        assert!(matches!(
            root.read_to_vec("crates/alpha/hello.txt", 4),
            Err(BoundedTreeError::FileTooLarge { max_bytes: 4, .. })
        ));
        Ok(())
    }

    #[test]
    fn bounded_tree_root_rejects_parent_dir_absolute_nul_and_unicode_ws() -> TestResult {
        let dir = tempfile::tempdir()?;
        let root = BoundedTreeRoot::open(dir.path())?;

        for bad in ["../escape.txt", "a/../../escape.txt", "/etc/passwd", ""] {
            assert!(
                matches!(
                    root.resolve_no_symlinks(bad),
                    Err(BoundedTreeError::LexicalEscape { .. })
                ),
                "expected LexicalEscape for {bad:?}"
            );
        }
        for bad_chars in [
            "a\0b.txt",
            "a\nb.txt",
            "a\\b.txt",
            "a\u{00A0}b.txt",
            "a\u{200B}b.txt",
            "a\u{FEFF}b.txt",
        ] {
            assert!(
                matches!(
                    root.resolve_no_symlinks(bad_chars),
                    Err(BoundedTreeError::InvalidCharacters { .. })
                ),
                "expected InvalidCharacters for {bad_chars:?}"
            );
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn bounded_tree_root_rejects_leaf_intermediate_dangling_and_root_symlinks() -> TestResult {
        let outside = tempfile::tempdir()?;
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, b"top-secret")?;

        let inside = tempfile::tempdir()?;
        let root = BoundedTreeRoot::open(inside.path())?;

        // 1. Symlink leaf pointing outside root.
        std::os::unix::fs::symlink(&secret, inside.path().join("escape_leaf"))?;
        assert!(matches!(
            root.open_read_file("escape_leaf"),
            Err(BoundedTreeError::SymlinkEncountered { .. })
        ));

        // 2. Intermediate directory symlink pointing outside root.
        std::os::unix::fs::symlink(outside.path(), inside.path().join("escape_dir"))?;
        assert!(matches!(
            root.open_read_file("escape_dir/secret.txt"),
            Err(BoundedTreeError::SymlinkEncountered { .. })
        ));
        assert!(matches!(
            root.write_confined_file("escape_dir/pwned.txt", b"nope"),
            Err(BoundedTreeError::SymlinkEncountered { .. })
        ));
        assert!(!outside.path().join("pwned.txt").exists());

        // 3. Dangling symlink pointing to non-existent file outside root.
        let dangling_target = outside.path().join("created_via_dangling.txt");
        std::os::unix::fs::symlink(&dangling_target, inside.path().join("dangling_link"))?;
        assert!(matches!(
            root.open_read_file("dangling_link"),
            Err(BoundedTreeError::SymlinkEncountered { .. })
        ));
        assert!(matches!(
            root.write_confined_file("dangling_link", b"nope"),
            Err(BoundedTreeError::SymlinkEncountered { .. })
        ));
        assert!(!dangling_target.exists());

        // 4. Symlink used as root directory itself is rejected fail-closed.
        let root_link = outside.path().join("root_symlink");
        std::os::unix::fs::symlink(inside.path(), &root_link)?;
        assert!(matches!(
            BoundedTreeRoot::open(&root_link),
            Err(BoundedTreeError::SymlinkEncountered { .. })
        ));
        Ok(())
    }
}
