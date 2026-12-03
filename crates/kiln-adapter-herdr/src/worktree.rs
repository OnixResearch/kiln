//! Pure Git, Jujutsu, and BranchFS + Pijul workspace hygiene, canonical
//! ephemeral paths, command argument builders, and optional hermetic
//! `nix develop` dev-shell wrapping.
//!
//! No I/O, child execution, clocks, or network calls live here.
//! [`crate::client::HerdrClient`] owns bounded subprocess execution and calls
//! into this module to validate paths and construct exact argv lists.

use serde::{Deserialize, Serialize};

use crate::client::{HerdrFailure, MAX_HANDLE_BYTES, branch_name, commit_hex};
use crate::inventory::{
    MAX_AGENT_ARG_BYTES, MAX_PATH_BYTES, absolute_path, repository_name, token,
};

/// Canonical relative directory under `$HOME` for ephemeral worktrees:
/// `$HOME/.local/state/worktrees/<org>/<repo>/<slug>`.
pub const DEFAULT_WORKTREE_STATE_SUBDIR: &str = ".local/state/worktrees";
/// Canonical relative directory under `$HOME` for BranchFS + Pijul state:
/// `$HOME/.local/state/kiln-branchfs/<org>/<repo>/...`.
pub const DEFAULT_BRANCHFS_STATE_SUBDIR: &str = ".local/state/kiln-branchfs";
/// Default executable name for Kiln's BranchFS + Pijul FUSE-3 CLI.
pub const DEFAULT_BRANCHFS_FUSE_PROGRAM: &str = "kiln-branchfs-fuse";
/// Canonical off-FUSE build cache kind for Rust `CARGO_TARGET_DIR`.
pub const DEFAULT_BRANCHFS_CARGO_CACHE_KIND: &str = "cargo-target";
/// Default `nix` executable name when wrapping worker launches in `nix develop`.
pub const DEFAULT_NIX_PROGRAM: &str = "nix";
/// Maximum byte length of an ephemeral worktree/workspace slug.
pub const MAX_WORKTREE_SLUG_BYTES: usize = 64;
/// Maximum byte length of a Jujutsu revision token passed to `--revision`.
pub const MAX_JJ_REVISION_BYTES: usize = 128;
/// Maximum number of extra flags passed to `nix develop` before `--command`.
pub const MAX_DEV_SHELL_FLAGS: usize = 16;
/// Maximum number of `--allow <PREFIX>` flags admitted on a single BranchFS mount.
pub const MAX_BRANCHFS_ALLOW_PREFIXES: usize = 64;
/// Maximum byte length of a single BranchFS `--allow` path prefix.
pub const MAX_BRANCHFS_ALLOW_PREFIX_BYTES: usize = 256;
/// Maximum number of change hashes admitted in one `compose --changes` command.
pub const MAX_BRANCHFS_COMPOSE_CHANGES: usize = 256;
/// Maximum byte length of a single Pijul change hash token.
pub const MAX_BRANCHFS_CHANGE_HASH_BYTES: usize = 128;
/// Maximum byte length of a Pijul channel name.
pub const MAX_BRANCHFS_CHANNEL_BYTES: usize = 64;
/// Maximum byte length of a Pijul delta commit message.
pub const MAX_BRANCHFS_MESSAGE_BYTES: usize = 512;
/// Metadata directory prefixes that can NEVER be passed to BranchFS `--allow`.
pub const BRANCHFS_DENIED_PREFIXES: [&str; 3] = [".git", ".pijul", ".kiln"];

/// Version-control backend used to provision and forget ephemeral workspaces.
///
/// Defaults to [`Self::Git`] so existing callers and JSON payloads stay
/// backward-compatible.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorktreeVcsKind {
    #[default]
    Git,
    Jujutsu,
    #[serde(rename = "branchfs-pijul")]
    BranchFsPijul,
}

impl WorktreeVcsKind {
    /// Explicit default function for `#[serde(default = "...")]`.
    #[must_use]
    pub const fn default_kind() -> Self {
        Self::Git
    }

    /// Stable lowercase identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::Jujutsu => "jujutsu",
            Self::BranchFsPijul => "branchfs-pijul",
        }
    }
}

fn default_nix_program() -> String {
    DEFAULT_NIX_PROGRAM.to_owned()
}

const fn default_none_string() -> Option<String> {
    None
}

const fn default_empty_vec() -> Vec<String> {
    Vec::new()
}

/// Optional hermetic dev-shell wrapper configuration (`nix develop --command ...`).
///
/// Wrapping worker invocations ensures repository-pinned tools (`pkg-config`,
/// `openssl`, `nickel`, `cargo`, etc.) are always available regardless of the
/// host's default `PATH`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevShellConfig {
    /// `nix` binary name (`"nix"`) or absolute path (e.g. `/run/current-system/sw/bin/nix`).
    #[serde(default = "default_nix_program")]
    pub nix_program: String,
    /// Optional flake reference (e.g. `"path:/home/brittonr/git/OnixResearch/kiln"` or `".#default"`).
    /// When `None`, `nix develop --command ...` evaluates the working directory's flake.
    #[serde(
        default = "default_none_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub flake_ref: Option<String>,
    /// Optional extra flags passed to `nix develop` before `--command`.
    #[serde(default = "default_empty_vec", skip_serializing_if = "Vec::is_empty")]
    pub extra_flags: Vec<String>,
}

impl Default for DevShellConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl DevShellConfig {
    /// Default dev-shell wrapper using `nix develop --command ...` in the worktree directory.
    #[must_use]
    pub fn new() -> Self {
        Self {
            nix_program: default_nix_program(),
            flake_ref: None,
            extra_flags: Vec::new(),
        }
    }

    /// Set an explicit flake reference (e.g. `"path:/srv/repo"` or `".#ci"`).
    #[must_use]
    pub fn with_flake_ref(mut self, flake_ref: impl Into<String>) -> Self {
        self.flake_ref = Some(flake_ref.into());
        self
    }

    /// Override the `nix` executable path (must be `"nix"` or an absolute path).
    #[must_use]
    pub fn with_nix_program(mut self, nix_program: impl Into<String>) -> Self {
        self.nix_program = nix_program.into();
        self
    }

    /// Attach extra flags placed before `--command` (e.g. `["--no-update-lock-file"]`).
    #[must_use]
    pub fn with_extra_flags(mut self, extra_flags: Vec<String>) -> Self {
        self.extra_flags = extra_flags;
        self
    }

    /// Validate every field of the dev-shell configuration before constructing argv.
    ///
    /// # Errors
    /// Returns `FailureClass::Rejected` if `nix_program`, `flake_ref`, or any
    /// flag is malformed or attempts option/command boundary injection.
    pub fn validate(&self) -> Result<(), HerdrFailure> {
        let valid_program = self.nix_program == DEFAULT_NIX_PROGRAM
            || (absolute_path(&self.nix_program)
                && token(&self.nix_program, MAX_PATH_BYTES)
                && !self.nix_program.starts_with('-'));
        if !valid_program {
            return Err(HerdrFailure::rejected(
                "dev-shell nix_program must be \"nix\" or an absolute path without whitespace",
            ));
        }
        if let Some(flake_ref) = &self.flake_ref
            && (!token(flake_ref, MAX_PATH_BYTES)
                || flake_ref.starts_with('-')
                || flake_ref.split('/').any(|segment| segment == ".."))
        {
            return Err(HerdrFailure::rejected(
                "dev-shell flake_ref is invalid, starts with '-', or contains '..'",
            ));
        }
        if self.extra_flags.len() > MAX_DEV_SHELL_FLAGS {
            return Err(HerdrFailure::rejected(
                "dev-shell extra_flags exceeds its bound",
            ));
        }
        for flag in &self.extra_flags {
            if !token(flag, MAX_AGENT_ARG_BYTES)
                || flag == "--command"
                || flag == "-c"
                || flag.starts_with("--command=")
            {
                return Err(HerdrFailure::rejected(
                    "dev-shell extra flag is invalid or attempts to override --command",
                ));
            }
        }
        Ok(())
    }
}

/// Specification for provisioning an ephemeral Git or Jujutsu worktree.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeProvisionSpec {
    /// VCS backend (`git` when omitted for backward compatibility; `jujutsu` for `jj`).
    #[serde(default = "WorktreeVcsKind::default_kind")]
    pub vcs: WorktreeVcsKind,
    /// Absolute path to the canonical repository checkout.
    pub checkout: String,
    /// Repository identifier (`<org>/<repo>`).
    pub repository: String,
    /// Unique ephemeral workspace slug (e.g. `kiln-0123456789ab` or `fix-swarm`).
    pub slug: String,
    /// Absolute ephemeral destination path (validated for worktree hygiene).
    pub path: String,
    /// Git branch name (required for `Git`; optional for `Jujutsu`).
    #[serde(
        default = "default_none_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub branch: Option<String>,
    /// Exact base commit/revision (required SHA-1/SHA-256 hex for `Git`; optional `--revision` for `Jujutsu`).
    #[serde(
        default = "default_none_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub base_revision: Option<String>,
}

/// Pure command specification returned by worktree provisioning/teardown builders.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorktreeCommand {
    pub program: String,
    pub args: Vec<String>,
}

/// Validate an ephemeral worktree/workspace slug:
/// `[A-Za-z0-9][A-Za-z0-9._-]{0,63}`, no `..`, no trailing `.`.
#[must_use]
pub fn valid_worktree_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= MAX_WORKTREE_SLUG_BYTES
        && slug
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && !slug.ends_with('.')
        && !slug.contains("..")
        && slug.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.'
        })
}

fn valid_jj_revision(rev: &str) -> bool {
    token(rev, MAX_JJ_REVISION_BYTES) && !rev.starts_with('-')
}

fn is_path_equal_or_under(candidate: &str, base: &str) -> bool {
    let candidate_trimmed = candidate.trim_end_matches('/');
    let base_trimmed = base.trim_end_matches('/');
    if candidate_trimmed == base_trimmed {
        return true;
    }
    candidate_trimmed
        .strip_prefix(base_trimmed)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn is_under_canonical_git_tree(path: &str) -> bool {
    const WORKTREES_SEG: &str = "/.local/state/worktrees";
    const BRANCHFS_SEG: &str = "/.local/state/kiln-branchfs";
    let prefix = [WORKTREES_SEG, BRANCHFS_SEG]
        .into_iter()
        .find_map(|marker| {
            let (before, after) = path.split_once(marker)?;
            if after.is_empty() || after.starts_with('/') {
                Some(before)
            } else {
                None
            }
        })
        .unwrap_or(path);
    prefix.split('/').any(|segment| segment == "git")
}

fn validate_clean_absolute_path(path: &str, label: &str) -> Result<(), HerdrFailure> {
    if !absolute_path(path)
        || !token(path, MAX_PATH_BYTES)
        || path.trim_end_matches('/').is_empty()
        || path.split('/').any(|segment| segment == ".")
    {
        return Err(HerdrFailure::rejected(format!("{label} path is invalid")));
    }
    Ok(())
}

fn paths_overlap(left: &str, right: &str) -> bool {
    is_path_equal_or_under(left, right) || is_path_equal_or_under(right, left)
}

/// Enforce worktree path hygiene:
/// - must be an absolute path without `..`, `.`, whitespace, or control chars,
/// - must NOT be under `/tmp` or `/var/tmp` (or `/private/tmp`, `/private/var/tmp`),
/// - must NOT be equal to, nested inside, or an ancestor of `canonical_checkout`,
/// - must NOT live under a canonical repository checkout tree (`~/git/...`).
///
/// # Errors
/// Returns `FailureClass::Rejected` when the path violates any hygiene rule.
pub fn validate_worktree_path(
    path: &str,
    canonical_checkout: Option<&str>,
) -> Result<(), HerdrFailure> {
    if !absolute_path(path)
        || !token(path, MAX_PATH_BYTES)
        || path.trim_end_matches('/').is_empty()
        || path.split('/').any(|segment| segment == ".")
    {
        return Err(HerdrFailure::rejected("worktree path is invalid"));
    }

    for forbidden_root in ["/tmp", "/var/tmp", "/private/tmp", "/private/var/tmp"] {
        if is_path_equal_or_under(path, forbidden_root) {
            return Err(HerdrFailure::rejected(format!(
                "worktree path must not live under {forbidden_root}; use ~/.local/state/worktrees/<org>/<repo>/<slug>"
            )));
        }
    }

    if is_under_canonical_git_tree(path) {
        return Err(HerdrFailure::rejected(
            "worktree path must not live under a canonical ~/git/ repository tree; use ~/.local/state/worktrees/<org>/<repo>/<slug>",
        ));
    }

    if let Some(checkout) = canonical_checkout {
        if !absolute_path(checkout) {
            return Err(HerdrFailure::rejected("canonical checkout path is invalid"));
        }
        if is_path_equal_or_under(path, checkout) || is_path_equal_or_under(checkout, path) {
            return Err(HerdrFailure::rejected(
                "worktree path must not overlap the canonical repository checkout",
            ));
        }
    }

    Ok(())
}

/// Construct and validate a canonical ephemeral worktree path:
/// `<home>/.local/state/worktrees/<org>/<repo>/<slug>`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if `home`, `repository`, `slug`, or the
/// resulting path violates bounds or worktree hygiene.
pub fn canonical_worktree_path(
    home: &str,
    repository: &str,
    slug: &str,
) -> Result<String, HerdrFailure> {
    let trimmed_home = home.trim_end_matches('/');
    if trimmed_home.is_empty()
        || !absolute_path(trimmed_home)
        || !token(trimmed_home, MAX_PATH_BYTES)
    {
        return Err(HerdrFailure::rejected("home directory path is invalid"));
    }
    let root = format!("{trimmed_home}/{DEFAULT_WORKTREE_STATE_SUBDIR}");
    worktree_path_under_root(&root, repository, slug, None)
}

/// Construct and validate `<worktree_root>/<org>/<repo>/<slug>`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if any component or the combined path
/// violates bounds or worktree hygiene.
pub fn worktree_path_under_root(
    worktree_root: &str,
    repository: &str,
    slug: &str,
    canonical_checkout: Option<&str>,
) -> Result<String, HerdrFailure> {
    if !repository_name(repository) {
        return Err(HerdrFailure::rejected(
            "repository must be formatted as <org>/<repo>",
        ));
    }
    if !valid_worktree_slug(slug) {
        return Err(HerdrFailure::rejected("worktree slug is invalid"));
    }
    let trimmed_root = worktree_root.trim_end_matches('/');
    if trimmed_root.is_empty() || !absolute_path(trimmed_root) {
        return Err(HerdrFailure::rejected("worktree root is invalid"));
    }
    let path = format!("{trimmed_root}/{repository}/{slug}");
    validate_worktree_path(&path, canonical_checkout)?;
    Ok(path)
}

/// Build pure argv for `jj --repository <checkout> workspace add --name <slug> [--revision <rev>] <path>`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if `checkout`, `slug`, `path`, or `revision`
/// fails validation or worktree path hygiene.
pub fn jj_workspace_add_args(
    checkout: &str,
    slug: &str,
    path: &str,
    revision: Option<&str>,
) -> Result<Vec<String>, HerdrFailure> {
    if !absolute_path(checkout) || !token(checkout, MAX_PATH_BYTES) {
        return Err(HerdrFailure::rejected("checkout path is invalid"));
    }
    if !valid_worktree_slug(slug) {
        return Err(HerdrFailure::rejected("worktree slug is invalid"));
    }
    validate_worktree_path(path, Some(checkout))?;
    if let Some(rev) = revision
        && !valid_jj_revision(rev)
    {
        return Err(HerdrFailure::rejected("jj workspace revision is invalid"));
    }
    let mut args = vec![
        "--repository".to_owned(),
        checkout.to_owned(),
        "workspace".to_owned(),
        "add".to_owned(),
        "--name".to_owned(),
        slug.to_owned(),
    ];
    if let Some(rev) = revision {
        args.push("--revision".to_owned());
        args.push(rev.to_owned());
    }
    args.push(path.to_owned());
    Ok(args)
}

/// Build pure argv for `jj --repository <checkout> workspace forget <slug>`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if `checkout` or `slug` is invalid.
pub fn jj_workspace_forget_args(checkout: &str, slug: &str) -> Result<Vec<String>, HerdrFailure> {
    if !absolute_path(checkout) || !token(checkout, MAX_PATH_BYTES) {
        return Err(HerdrFailure::rejected("checkout path is invalid"));
    }
    if !valid_worktree_slug(slug) {
        return Err(HerdrFailure::rejected("worktree slug is invalid"));
    }
    Ok(vec![
        "--repository".to_owned(),
        checkout.to_owned(),
        "workspace".to_owned(),
        "forget".to_owned(),
        slug.to_owned(),
    ])
}

/// Build pure argv for `git -C <checkout> worktree add -b <branch> <path> <base>`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if any input fails validation or worktree hygiene.
pub fn git_worktree_add_args(
    checkout: &str,
    branch: &str,
    base: &str,
    path: &str,
) -> Result<Vec<String>, HerdrFailure> {
    if !absolute_path(checkout) || !token(checkout, MAX_PATH_BYTES) {
        return Err(HerdrFailure::rejected("checkout path is invalid"));
    }
    if !branch_name(branch) {
        return Err(HerdrFailure::rejected("worktree branch is invalid"));
    }
    if !commit_hex(base) {
        return Err(HerdrFailure::rejected(
            "worktree base must be a full commit id",
        ));
    }
    validate_worktree_path(path, Some(checkout))?;
    Ok(vec![
        "-C".to_owned(),
        checkout.to_owned(),
        "worktree".to_owned(),
        "add".to_owned(),
        "-b".to_owned(),
        branch.to_owned(),
        path.to_owned(),
        base.to_owned(),
    ])
}

/// Build pure argv for `git -C <checkout> worktree remove --force <path>`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if `checkout` or `path` fails validation or hygiene.
pub fn git_worktree_remove_args(checkout: &str, path: &str) -> Result<Vec<String>, HerdrFailure> {
    if !absolute_path(checkout) || !token(checkout, MAX_PATH_BYTES) {
        return Err(HerdrFailure::rejected("checkout path is invalid"));
    }
    validate_worktree_path(path, Some(checkout))?;
    Ok(vec![
        "-C".to_owned(),
        checkout.to_owned(),
        "worktree".to_owned(),
        "remove".to_owned(),
        "--force".to_owned(),
        path.to_owned(),
    ])
}

/// Build backward-compatible legacy `herdr worktree create` argv while enforcing
/// worktree path hygiene.
///
/// # Errors
/// Returns `FailureClass::Rejected` if any input fails validation or hygiene.
pub fn herdr_git_worktree_create_args(
    checkout: &str,
    branch: &str,
    base: &str,
    path: &str,
    label: &str,
) -> Result<Vec<String>, HerdrFailure> {
    if !absolute_path(checkout) || !token(checkout, MAX_PATH_BYTES) {
        return Err(HerdrFailure::rejected("checkout path is invalid"));
    }
    if !branch_name(branch) {
        return Err(HerdrFailure::rejected("worktree branch is invalid"));
    }
    if !commit_hex(base) {
        return Err(HerdrFailure::rejected(
            "worktree base must be a full commit id",
        ));
    }
    validate_worktree_path(path, Some(checkout))?;
    if !token(label, MAX_HANDLE_BYTES) || label.starts_with('-') {
        return Err(HerdrFailure::rejected("worktree label is invalid"));
    }
    Ok(vec![
        "worktree".to_owned(),
        "create".to_owned(),
        "--cwd".to_owned(),
        checkout.to_owned(),
        "--branch".to_owned(),
        branch.to_owned(),
        "--base".to_owned(),
        base.to_owned(),
        "--path".to_owned(),
        path.to_owned(),
        "--label".to_owned(),
        label.to_owned(),
        "--no-focus".to_owned(),
    ])
}

/// Canonical BranchFS + Pijul state layout derived under
/// `$HOME/.local/state/kiln-branchfs/<org>/<repo>/...`.
///
/// Every path is validated via [`validate_worktree_path`] (rejecting `/tmp`,
/// `/var/tmp`, `~/git/...`, `..` traversal, and overlap with the canonical
/// checkout). `cache_root` is guaranteed to live off-FUSE outside `mountpoint`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchFsWorkspaceLayout {
    pub pijul_repo: String,
    pub storage_dir: String,
    pub mountpoint: String,
    pub control_socket: String,
    pub cache_root: String,
}

impl BranchFsWorkspaceLayout {
    /// Derive and validate the canonical BranchFS + Pijul state layout under
    /// `<home>/.local/state/kiln-branchfs/<org>/<repo>/...`.
    ///
    /// # Errors
    /// Returns `FailureClass::Rejected` if `home`, `repository`, `branch`, or
    /// any derived path fails hygiene validation.
    pub fn canonical(home: &str, repository: &str, branch: &str) -> Result<Self, HerdrFailure> {
        canonical_branchfs_layout(home, repository, branch)
    }

    /// Derive and validate a BranchFS + Pijul layout under `state_root`.
    ///
    /// # Errors
    /// Returns `FailureClass::Rejected` if any component or derived path fails
    /// hygiene validation or overlaps `canonical_checkout`.
    pub fn under_root(
        state_root: &str,
        repository: &str,
        branch: &str,
        canonical_checkout: Option<&str>,
    ) -> Result<Self, HerdrFailure> {
        branchfs_layout_under_root(state_root, repository, branch, canonical_checkout)
    }

    /// Validate every path in this layout via [`validate_worktree_path`] and
    /// verify off-FUSE isolation between `mountpoint`, `storage_dir`,
    /// `control_socket`, and `cache_root`.
    ///
    /// # Errors
    /// Returns `FailureClass::Rejected` if any path violates hygiene or
    /// isolation invariants.
    pub fn validate(&self, canonical_checkout: Option<&str>) -> Result<(), HerdrFailure> {
        for path in [
            &self.pijul_repo,
            &self.storage_dir,
            &self.mountpoint,
            &self.control_socket,
            &self.cache_root,
        ] {
            validate_worktree_path(path, canonical_checkout)?;
        }
        if paths_overlap(&self.mountpoint, &self.cache_root) {
            return Err(HerdrFailure::rejected(
                "branchfs cache_root must live off-FUSE outside mountpoint",
            ));
        }
        if paths_overlap(&self.mountpoint, &self.control_socket) {
            return Err(HerdrFailure::rejected(
                "branchfs control_socket must live out-of-band outside mountpoint",
            ));
        }
        if paths_overlap(&self.mountpoint, &self.storage_dir) {
            return Err(HerdrFailure::rejected(
                "branchfs storage_dir must not overlap mountpoint",
            ));
        }
        Ok(())
    }

    /// Derive and validate the off-FUSE `CARGO_TARGET_DIR` for `branch`:
    /// `<cache_root>/<branch>/cargo-target`.
    ///
    /// # Errors
    /// Returns `FailureClass::Rejected` if `branch` is invalid, the derived
    /// target path fails [`validate_worktree_path`], or it overlaps
    /// `self.mountpoint`.
    pub fn cargo_target_dir(&self, branch: &str) -> Result<String, HerdrFailure> {
        if !valid_worktree_slug(branch) {
            return Err(HerdrFailure::rejected("branchfs branch slug is invalid"));
        }
        validate_worktree_path(&self.mountpoint, None)?;
        validate_worktree_path(&self.cache_root, None)?;
        let trimmed_cache = self.cache_root.trim_end_matches('/');
        let target_dir = format!("{trimmed_cache}/{branch}/{DEFAULT_BRANCHFS_CARGO_CACHE_KIND}");
        validate_worktree_path(&target_dir, Some(&self.mountpoint))?;
        Ok(target_dir)
    }
}

/// Construct and validate the canonical BranchFS + Pijul workspace layout under
/// `<home>/.local/state/kiln-branchfs/<org>/<repo>/...`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if `home`, `repository`, `branch`, or any
/// derived path fails [`validate_worktree_path`].
pub fn canonical_branchfs_layout(
    home: &str,
    repository: &str,
    branch: &str,
) -> Result<BranchFsWorkspaceLayout, HerdrFailure> {
    let trimmed_home = home.trim_end_matches('/');
    if trimmed_home.is_empty()
        || !absolute_path(trimmed_home)
        || !token(trimmed_home, MAX_PATH_BYTES)
    {
        return Err(HerdrFailure::rejected("home directory path is invalid"));
    }
    let state_root = format!("{trimmed_home}/{DEFAULT_BRANCHFS_STATE_SUBDIR}");
    branchfs_layout_under_root(&state_root, repository, branch, None)
}

/// Construct and validate a BranchFS + Pijul workspace layout under
/// `<state_root>/<org>/<repo>/...`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if any component or derived path fails
/// [`validate_worktree_path`] or overlaps `canonical_checkout`.
pub fn branchfs_layout_under_root(
    state_root: &str,
    repository: &str,
    branch: &str,
    canonical_checkout: Option<&str>,
) -> Result<BranchFsWorkspaceLayout, HerdrFailure> {
    if !repository_name(repository) {
        return Err(HerdrFailure::rejected(
            "repository must be formatted as <org>/<repo>",
        ));
    }
    if !valid_worktree_slug(branch) {
        return Err(HerdrFailure::rejected("branchfs branch slug is invalid"));
    }
    let trimmed_root = state_root.trim_end_matches('/');
    if trimmed_root.is_empty() || !absolute_path(trimmed_root) {
        return Err(HerdrFailure::rejected("branchfs state root is invalid"));
    }
    let repo_root = format!("{trimmed_root}/{repository}");
    let layout = BranchFsWorkspaceLayout {
        pijul_repo: format!("{repo_root}/pijul"),
        storage_dir: format!("{repo_root}/storage"),
        mountpoint: format!("{repo_root}/mounts/{branch}"),
        control_socket: format!("{repo_root}/sockets/{branch}.sock"),
        cache_root: format!("{repo_root}/cache"),
    };
    layout.validate(canonical_checkout)?;
    Ok(layout)
}

/// Specification for mounting a capability-fenced BranchFS + Pijul workspace
/// via `kiln-branchfs-fuse mount ...`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchFsMountSpec {
    /// Immutable base directory mounted read-only under the CoW layer.
    pub base: String,
    /// Copy-on-write storage root directory.
    pub storage: String,
    /// FUSE-3 mountpoint directory.
    pub mountpoint: String,
    /// Out-of-band Unix domain socket for branch control commands.
    pub socket: String,
    /// Branch identifier (single leaf slug).
    pub branch: String,
    /// Kiln claim fence (must be >= 1).
    pub fence: u64,
    /// Claim-scoped allowed repository-relative write prefixes (`--allow <PREFIX>`).
    /// Empty means whole-repository write scope (minus `.git`, `.pijul`, `.kiln`).
    #[serde(default = "default_empty_vec", skip_serializing_if = "Vec::is_empty")]
    pub allow_prefixes: Vec<String>,
    /// Optional CoW storage byte quota (`--quota-bytes`, must be >= 1 when set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_bytes: Option<u64>,
    /// Optional off-FUSE build cache root (`--cache-root`, must live outside `mountpoint`).
    #[serde(
        default = "default_none_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_root: Option<String>,
}

/// Validate a single repository-relative prefix passed to `kiln-branchfs-fuse mount --allow`.
///
/// Rejects empty, oversized, absolute, backslash, whitespace/control, flag-like
/// (`-...`), `.` / `..` traversal, and ANY prefix targeting `.git`, `.pijul`,
/// or `.kiln` (at any path component, ASCII case-insensitively).
///
/// # Errors
/// Returns `FailureClass::Rejected` if the prefix violates any confinement rule.
pub fn validate_branchfs_allow_prefix(prefix: &str) -> Result<(), HerdrFailure> {
    if prefix.is_empty()
        || prefix.len() > MAX_BRANCHFS_ALLOW_PREFIX_BYTES
        || prefix
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(HerdrFailure::rejected(
            "branchfs --allow prefix is empty, too long, or contains whitespace/controls",
        ));
    }
    if prefix.starts_with('/')
        || prefix.ends_with('/')
        || prefix.starts_with('-')
        || prefix.contains('\\')
    {
        return Err(HerdrFailure::rejected(
            "branchfs --allow prefix must be a clean relative path not starting with '-'",
        ));
    }
    for segment in prefix.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(HerdrFailure::rejected(
                "branchfs --allow prefix must not contain empty, '.', or '..' segments",
            ));
        }
        if BRANCHFS_DENIED_PREFIXES
            .iter()
            .any(|denied| segment.eq_ignore_ascii_case(denied))
        {
            return Err(HerdrFailure::rejected(format!(
                "branchfs --allow prefix must never target protected metadata directory '{segment}'"
            )));
        }
    }
    Ok(())
}

fn valid_branchfs_channel(channel: &str) -> bool {
    !channel.is_empty()
        && channel.len() <= MAX_BRANCHFS_CHANNEL_BYTES
        && channel
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && !channel.ends_with('/')
        && !channel.ends_with('.')
        && !channel.contains("..")
        && !channel.contains("//")
        && channel.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || byte == b'-'
                || byte == b'_'
                || byte == b'.'
                || byte == b'/'
        })
}

fn valid_branchfs_change_hash(hash: &str) -> bool {
    !hash.is_empty()
        && hash.len() <= MAX_BRANCHFS_CHANGE_HASH_BYTES
        && !hash.starts_with('-')
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Build pure argv for:
/// `kiln-branchfs-fuse mount --base <DIR> --storage <DIR> --mountpoint <DIR>
///  --socket <UDS> --branch <ID> --fence <N> [--allow <PREFIX>]...
///  [--quota-bytes <N>] [--cache-root <DIR>]`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if any path, branch slug, fence, quota,
/// off-FUSE cache root, or `--allow` prefix (including `.git`/`.pijul`/`.kiln`)
/// fails validation.
pub fn branchfs_mount_args(spec: &BranchFsMountSpec) -> Result<Vec<String>, HerdrFailure> {
    validate_clean_absolute_path(&spec.base, "branchfs base")?;
    validate_worktree_path(&spec.storage, Some(&spec.base))?;
    validate_worktree_path(&spec.mountpoint, Some(&spec.base))?;
    validate_worktree_path(&spec.socket, Some(&spec.base))?;
    if paths_overlap(&spec.mountpoint, &spec.socket) {
        return Err(HerdrFailure::rejected(
            "branchfs control socket must live out-of-band outside mountpoint",
        ));
    }
    if paths_overlap(&spec.mountpoint, &spec.storage) {
        return Err(HerdrFailure::rejected(
            "branchfs storage directory must not overlap mountpoint",
        ));
    }
    if !valid_worktree_slug(&spec.branch) {
        return Err(HerdrFailure::rejected("branchfs branch slug is invalid"));
    }
    if spec.fence == 0 {
        return Err(HerdrFailure::rejected("branchfs fence must be >= 1"));
    }
    if spec.allow_prefixes.len() > MAX_BRANCHFS_ALLOW_PREFIXES {
        return Err(HerdrFailure::rejected(
            "branchfs allow_prefixes exceeds its bound",
        ));
    }
    for prefix in &spec.allow_prefixes {
        validate_branchfs_allow_prefix(prefix)?;
    }
    if spec.quota_bytes == Some(0) {
        return Err(HerdrFailure::rejected(
            "branchfs quota_bytes must be greater than zero",
        ));
    }
    if let Some(cache_root) = &spec.cache_root {
        validate_worktree_path(cache_root, Some(&spec.base))?;
        if paths_overlap(&spec.mountpoint, cache_root) {
            return Err(HerdrFailure::rejected(
                "branchfs cache_root must live off-FUSE outside mountpoint",
            ));
        }
    }

    let capacity = 13usize
        .saturating_add(spec.allow_prefixes.len().saturating_mul(2))
        .saturating_add(usize::from(spec.quota_bytes.is_some()).saturating_mul(2))
        .saturating_add(usize::from(spec.cache_root.is_some()).saturating_mul(2));
    let mut args = Vec::with_capacity(capacity);
    args.push("mount".to_owned());
    args.push("--base".to_owned());
    args.push(spec.base.clone());
    args.push("--storage".to_owned());
    args.push(spec.storage.clone());
    args.push("--mountpoint".to_owned());
    args.push(spec.mountpoint.clone());
    args.push("--socket".to_owned());
    args.push(spec.socket.clone());
    args.push("--branch".to_owned());
    args.push(spec.branch.clone());
    args.push("--fence".to_owned());
    args.push(spec.fence.to_string());
    for prefix in &spec.allow_prefixes {
        args.push("--allow".to_owned());
        args.push(prefix.clone());
    }
    if let Some(quota_bytes) = spec.quota_bytes {
        args.push("--quota-bytes".to_owned());
        args.push(quota_bytes.to_string());
    }
    if let Some(cache_root) = &spec.cache_root {
        args.push("--cache-root".to_owned());
        args.push(cache_root.clone());
    }
    Ok(args)
}

/// Build pure argv for:
/// `kiln-branchfs-fuse export-delta --socket <UDS> --branch <ID> --pijul-repo <DIR>
///  [--channel <CH>] [--message <MSG>]`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if any path, branch slug, channel, or
/// message fails validation.
pub fn branchfs_export_delta_args(
    socket: &str,
    branch: &str,
    pijul_repo: &str,
    channel: Option<&str>,
    message: Option<&str>,
) -> Result<Vec<String>, HerdrFailure> {
    validate_worktree_path(socket, None)?;
    if !valid_worktree_slug(branch) {
        return Err(HerdrFailure::rejected("branchfs branch slug is invalid"));
    }
    validate_worktree_path(pijul_repo, None)?;
    if let Some(ch) = channel
        && !valid_branchfs_channel(ch)
    {
        return Err(HerdrFailure::rejected("branchfs channel name is invalid"));
    }
    if let Some(msg) = message
        && (msg.trim().is_empty()
            || msg.len() > MAX_BRANCHFS_MESSAGE_BYTES
            || msg.chars().any(char::is_control))
    {
        return Err(HerdrFailure::rejected(
            "branchfs export-delta message is empty, too long, or contains control characters",
        ));
    }

    let mut args = vec![
        "export-delta".to_owned(),
        "--socket".to_owned(),
        socket.to_owned(),
        "--branch".to_owned(),
        branch.to_owned(),
        "--pijul-repo".to_owned(),
        pijul_repo.to_owned(),
    ];
    if let Some(ch) = channel {
        args.push("--channel".to_owned());
        args.push(ch.to_owned());
    }
    if let Some(msg) = message {
        args.push("--message".to_owned());
        args.push(msg.to_owned());
    }
    Ok(args)
}

/// Build pure argv for:
/// `kiln-branchfs-fuse compose --pijul-repo <DIR> --staging <CH> --changes <H1,H2,...>
///  [--project-git <DIR>]`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if any path, staging channel, change hash
/// list, or optional Git projection directory fails validation.
pub fn branchfs_compose_args(
    pijul_repo: &str,
    staging_channel: &str,
    changes: &[String],
    project_git: Option<&str>,
) -> Result<Vec<String>, HerdrFailure> {
    validate_worktree_path(pijul_repo, None)?;
    if !valid_branchfs_channel(staging_channel) {
        return Err(HerdrFailure::rejected(
            "branchfs staging channel name is invalid",
        ));
    }
    if changes.is_empty() || changes.len() > MAX_BRANCHFS_COMPOSE_CHANGES {
        return Err(HerdrFailure::rejected(
            "branchfs compose changes list must be non-empty and within bounds",
        ));
    }
    for hash in changes {
        if !valid_branchfs_change_hash(hash) {
            return Err(HerdrFailure::rejected(
                "branchfs compose change hash is invalid",
            ));
        }
    }
    if let Some(git_dir) = project_git {
        validate_clean_absolute_path(git_dir, "branchfs project-git")?;
        if paths_overlap(git_dir, pijul_repo) {
            return Err(HerdrFailure::rejected(
                "branchfs project-git directory must not overlap pijul_repo",
            ));
        }
    }

    let mut args = vec![
        "compose".to_owned(),
        "--pijul-repo".to_owned(),
        pijul_repo.to_owned(),
        "--staging".to_owned(),
        staging_channel.to_owned(),
        "--changes".to_owned(),
        changes.join(","),
    ];
    if let Some(git_dir) = project_git {
        args.push("--project-git".to_owned());
        args.push(git_dir.to_owned());
    }
    Ok(args)
}

/// Build pure argv for `kiln-branchfs-fuse abort --socket <UDS> --branch <ID>`.
///
/// # Errors
/// Returns `FailureClass::Rejected` if `socket` or `branch` fails validation.
pub fn branchfs_abort_args(socket: &str, branch: &str) -> Result<Vec<String>, HerdrFailure> {
    validate_worktree_path(socket, None)?;
    if !valid_worktree_slug(branch) {
        return Err(HerdrFailure::rejected("branchfs branch slug is invalid"));
    }
    Ok(vec![
        "abort".to_owned(),
        "--socket".to_owned(),
        socket.to_owned(),
        "--branch".to_owned(),
        branch.to_owned(),
    ])
}

/// Build a typed [`WorktreeCommand`] for `kiln-branchfs-fuse mount ...`.
///
/// # Errors
/// Propagates validation failures from [`branchfs_mount_args`].
pub fn build_branchfs_mount_command(
    spec: &BranchFsMountSpec,
) -> Result<WorktreeCommand, HerdrFailure> {
    let args = branchfs_mount_args(spec)?;
    Ok(WorktreeCommand {
        program: DEFAULT_BRANCHFS_FUSE_PROGRAM.to_owned(),
        args,
    })
}

/// Build a typed [`WorktreeCommand`] for `kiln-branchfs-fuse abort ...`.
///
/// # Errors
/// Propagates validation failures from [`branchfs_abort_args`].
pub fn build_branchfs_abort_command(
    socket: &str,
    branch: &str,
) -> Result<WorktreeCommand, HerdrFailure> {
    let args = branchfs_abort_args(socket, branch)?;
    Ok(WorktreeCommand {
        program: DEFAULT_BRANCHFS_FUSE_PROGRAM.to_owned(),
        args,
    })
}

/// Build a typed VCS create command (`git` or `jj`) from [`WorktreeProvisionSpec`].
///
/// [`WorktreeVcsKind::BranchFsPijul`] fails closed here because BranchFS
/// mounting requires explicit claim fence, storage, socket, and write-scope
/// fields supplied via [`BranchFsMountSpec`] and [`branchfs_mount_args`].
///
/// # Errors
/// Returns `FailureClass::Rejected` if the spec is incomplete, requests
/// `BranchFsPijul` without a [`BranchFsMountSpec`], or violates worktree hygiene.
pub fn build_worktree_create_command(
    spec: &WorktreeProvisionSpec,
) -> Result<WorktreeCommand, HerdrFailure> {
    if !repository_name(&spec.repository) {
        return Err(HerdrFailure::rejected(
            "repository must be formatted as <org>/<repo>",
        ));
    }
    if !valid_worktree_slug(&spec.slug) {
        return Err(HerdrFailure::rejected("worktree slug is invalid"));
    }
    match spec.vcs {
        WorktreeVcsKind::Git => {
            let branch = spec
                .branch
                .as_deref()
                .ok_or_else(|| HerdrFailure::rejected("git worktree requires a branch"))?;
            let base = spec
                .base_revision
                .as_deref()
                .ok_or_else(|| HerdrFailure::rejected("git worktree requires a base commit id"))?;
            let args = git_worktree_add_args(&spec.checkout, branch, base, &spec.path)?;
            Ok(WorktreeCommand {
                program: "git".to_owned(),
                args,
            })
        }
        WorktreeVcsKind::Jujutsu => {
            let args = jj_workspace_add_args(
                &spec.checkout,
                &spec.slug,
                &spec.path,
                spec.base_revision.as_deref(),
            )?;
            Ok(WorktreeCommand {
                program: "jj".to_owned(),
                args,
            })
        }
        WorktreeVcsKind::BranchFsPijul => Err(HerdrFailure::rejected(
            "branchfs-pijul provisioning requires a BranchFsMountSpec via branchfs_mount_args",
        )),
    }
}

/// Build a typed VCS teardown command (`git worktree remove` or `jj workspace forget`).
///
/// [`WorktreeVcsKind::BranchFsPijul`] fails closed here because BranchFS
/// teardown requires the out-of-band UDS control socket via [`branchfs_abort_args`].
///
/// # Errors
/// Returns `FailureClass::Rejected` if required arguments are missing or invalid.
pub fn build_worktree_forget_command(
    vcs: WorktreeVcsKind,
    checkout: &str,
    slug: &str,
    path: Option<&str>,
) -> Result<WorktreeCommand, HerdrFailure> {
    match vcs {
        WorktreeVcsKind::Git => {
            let worktree_path = path.ok_or_else(|| {
                HerdrFailure::rejected("git worktree remove requires the worktree path")
            })?;
            let args = git_worktree_remove_args(checkout, worktree_path)?;
            Ok(WorktreeCommand {
                program: "git".to_owned(),
                args,
            })
        }
        WorktreeVcsKind::Jujutsu => {
            let args = jj_workspace_forget_args(checkout, slug)?;
            Ok(WorktreeCommand {
                program: "jj".to_owned(),
                args,
            })
        }
        WorktreeVcsKind::BranchFsPijul => Err(HerdrFailure::rejected(
            "branchfs-pijul teardown requires a control socket via branchfs_abort_args",
        )),
    }
}

/// Optionally wrap an inner command argv in `nix develop [<flake_ref>] [extra_flags...] --command <inner_argv...>`.
///
/// When `dev_shell` is `None`, returns `inner_argv` unchanged after validating
/// that it is non-empty and control-free.
///
/// # Errors
/// Returns `FailureClass::Rejected` if `inner_argv` is empty, contains control
/// characters, or `dev_shell` fails validation.
pub fn wrap_dev_shell_command(
    dev_shell: Option<&DevShellConfig>,
    inner_argv: &[String],
) -> Result<Vec<String>, HerdrFailure> {
    if inner_argv.is_empty() {
        return Err(HerdrFailure::rejected(
            "wrapped command argv must not be empty",
        ));
    }
    for arg in inner_argv {
        if arg.is_empty() || arg.chars().any(char::is_control) {
            return Err(HerdrFailure::rejected(
                "wrapped command argument is empty or contains control characters",
            ));
        }
    }
    let Some(cfg) = dev_shell else {
        return Ok(inner_argv.to_vec());
    };
    cfg.validate()?;
    let capacity = 3usize
        .saturating_add(usize::from(cfg.flake_ref.is_some()))
        .saturating_add(cfg.extra_flags.len())
        .saturating_add(inner_argv.len());
    let mut wrapped = Vec::with_capacity(capacity);
    wrapped.push(cfg.nix_program.clone());
    wrapped.push("develop".to_owned());
    if let Some(flake_ref) = &cfg.flake_ref {
        wrapped.push(flake_ref.clone());
    }
    wrapped.extend(cfg.extra_flags.iter().cloned());
    wrapped.push("--command".to_owned());
    wrapped.extend(inner_argv.iter().cloned());
    Ok(wrapped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::FailureClass;

    #[test]
    fn canonical_jj_workspace_add_and_forget_args_under_local_state_worktrees() {
        let path = canonical_worktree_path("/home/brittonr", "onixresearch/kiln", "fix-finding-6")
            .unwrap_or_else(|err| unreachable!("canonical worktree path must succeed: {err}"));
        assert_eq!(
            path,
            "/home/brittonr/.local/state/worktrees/onixresearch/kiln/fix-finding-6"
        );

        let add_args = jj_workspace_add_args(
            "/home/brittonr/git/OnixResearch/kiln",
            "fix-finding-6",
            &path,
            None,
        )
        .unwrap_or_else(|err| unreachable!("jj add args must build: {err}"));
        assert_eq!(
            add_args,
            vec![
                "--repository",
                "/home/brittonr/git/OnixResearch/kiln",
                "workspace",
                "add",
                "--name",
                "fix-finding-6",
                "/home/brittonr/.local/state/worktrees/onixresearch/kiln/fix-finding-6",
            ]
        );

        let rev = "a".repeat(40);
        let add_with_rev = jj_workspace_add_args(
            "/home/brittonr/git/OnixResearch/kiln",
            "fix-finding-6",
            &path,
            Some(&rev),
        )
        .unwrap_or_else(|err| unreachable!("jj add with rev must build: {err}"));
        assert_eq!(
            add_with_rev,
            vec![
                "--repository",
                "/home/brittonr/git/OnixResearch/kiln",
                "workspace",
                "add",
                "--name",
                "fix-finding-6",
                "--revision",
                rev.as_str(),
                "/home/brittonr/.local/state/worktrees/onixresearch/kiln/fix-finding-6",
            ]
        );

        let forget_args =
            jj_workspace_forget_args("/home/brittonr/git/OnixResearch/kiln", "fix-finding-6")
                .unwrap_or_else(|err| unreachable!("jj forget args must build: {err}"));
        assert_eq!(
            forget_args,
            vec![
                "--repository",
                "/home/brittonr/git/OnixResearch/kiln",
                "workspace",
                "forget",
                "fix-finding-6",
            ]
        );

        let forget_cmd = build_worktree_forget_command(
            WorktreeVcsKind::Jujutsu,
            "/home/brittonr/git/OnixResearch/kiln",
            "fix-finding-6",
            None,
        )
        .unwrap_or_else(|err| unreachable!("jj forget command must build: {err}"));
        assert_eq!(forget_cmd.program, "jj");
        assert_eq!(forget_cmd.args, forget_args);
    }

    #[test]
    fn worktree_path_hygiene_rejects_tmp_var_tmp_and_canonical_repo_paths() {
        let checkout = "/home/brittonr/git/OnixResearch/kiln";
        let rejected_paths = [
            "/tmp",
            "/tmp/kiln-wt",
            "/tmp/onixresearch/kiln/slug",
            "/var/tmp",
            "/var/tmp/kiln-wt",
            "/private/tmp/kiln-wt",
            "/private/var/tmp/kiln-wt",
            "/home/brittonr/git/OnixResearch/kiln",
            "/home/brittonr/git/OnixResearch/kiln/worktree-1",
            "/home/brittonr/git/OnixResearch/kiln-wt",
            "/home/brittonr/git/onix-core/wt",
            "/home/brittonr/.local/state/worktrees/../tmp/wt",
            "relative/worktree",
            "/home/brittonr/.local/state/worktrees/has space",
            "/",
        ];
        for bad in rejected_paths {
            let err = validate_worktree_path(bad, Some(checkout))
                .err()
                .unwrap_or_else(|| unreachable!("path {bad:?} must be rejected"));
            assert_eq!(err.class, FailureClass::Rejected, "path={bad:?}");

            let jj_err = jj_workspace_add_args(checkout, "good-slug", bad, None)
                .err()
                .unwrap_or_else(|| unreachable!("jj add must reject path {bad:?}"));
            assert_eq!(jj_err.class, FailureClass::Rejected, "jj path={bad:?}");
        }

        // Canonical repo whose name happens to be "git" still works under .local/state/worktrees.
        let legit_git_named = canonical_worktree_path("/home/brittonr", "owner/git", "slug-1")
            .unwrap_or_else(|err| unreachable!("owner/git under state/worktrees must pass: {err}"));
        assert_eq!(
            legit_git_named,
            "/home/brittonr/.local/state/worktrees/owner/git/slug-1"
        );
        assert!(validate_worktree_path(&legit_git_named, Some(checkout)).is_ok());
    }

    #[test]
    fn worktree_vcs_kind_defaults_to_git_and_preserves_backward_compatible_git_args() {
        assert_eq!(WorktreeVcsKind::default(), WorktreeVcsKind::Git);

        let base = "0".repeat(40);
        let json = serde_json::json!({
            "checkout": "/srv/kiln/src/kiln",
            "repository": "OnixResearch/kiln",
            "slug": "kiln-0123456789ab",
            "path": "/srv/kiln/worktrees/0123456789ab",
            "branch": "kiln/impl-0123456789ab",
            "base_revision": base,
        });
        let spec: WorktreeProvisionSpec = serde_json::from_value(json)
            .unwrap_or_else(|err| unreachable!("legacy spec without vcs must deserialize: {err}"));
        assert_eq!(spec.vcs, WorktreeVcsKind::Git);

        let cmd = build_worktree_create_command(&spec)
            .unwrap_or_else(|err| unreachable!("git create command must build: {err}"));
        assert_eq!(cmd.program, "git");
        assert_eq!(
            cmd.args,
            vec![
                "-C",
                "/srv/kiln/src/kiln",
                "worktree",
                "add",
                "-b",
                "kiln/impl-0123456789ab",
                "/srv/kiln/worktrees/0123456789ab",
                base.as_str(),
            ]
        );

        let herdr_args = herdr_git_worktree_create_args(
            "/srv/kiln/src/kiln",
            "kiln/impl-0123456789ab",
            &base,
            "/srv/kiln/worktrees/0123456789ab",
            "kiln-0123456789ab",
        )
        .unwrap_or_else(|err| unreachable!("legacy herdr git worktree args must build: {err}"));
        assert_eq!(
            herdr_args,
            vec![
                "worktree",
                "create",
                "--cwd",
                "/srv/kiln/src/kiln",
                "--branch",
                "kiln/impl-0123456789ab",
                "--base",
                base.as_str(),
                "--path",
                "/srv/kiln/worktrees/0123456789ab",
                "--label",
                "kiln-0123456789ab",
                "--no-focus",
            ]
        );
    }

    #[test]
    fn dev_shell_command_wrapping_supports_default_flake_and_rejects_injection() {
        let inner = vec!["omp".to_owned(), "--model".to_owned(), "fast".to_owned()];

        let passthrough = wrap_dev_shell_command(None, &inner)
            .unwrap_or_else(|err| unreachable!("None dev_shell must pass through: {err}"));
        assert_eq!(passthrough, inner);

        let default_cfg = DevShellConfig::new();
        let wrapped_default = wrap_dev_shell_command(Some(&default_cfg), &inner)
            .unwrap_or_else(|err| unreachable!("default dev_shell must wrap: {err}"));
        assert_eq!(
            wrapped_default,
            vec!["nix", "develop", "--command", "omp", "--model", "fast"]
        );

        let full_cfg = DevShellConfig::new()
            .with_nix_program("/run/current-system/sw/bin/nix")
            .with_flake_ref("path:/home/brittonr/git/OnixResearch/kiln")
            .with_extra_flags(vec!["--no-update-lock-file".to_owned()]);
        let wrapped_full = wrap_dev_shell_command(Some(&full_cfg), &inner)
            .unwrap_or_else(|err| unreachable!("full dev_shell must wrap: {err}"));
        assert_eq!(
            wrapped_full,
            vec![
                "/run/current-system/sw/bin/nix",
                "develop",
                "path:/home/brittonr/git/OnixResearch/kiln",
                "--no-update-lock-file",
                "--command",
                "omp",
                "--model",
                "fast",
            ]
        );

        // Negative cases: empty inner argv, option-injected flake_ref, relative nix binary,
        // and --command override in extra_flags.
        assert!(wrap_dev_shell_command(Some(&default_cfg), &[]).is_err());
        assert!(
            wrap_dev_shell_command(
                Some(&DevShellConfig::new().with_flake_ref("--impure")),
                &inner
            )
            .is_err()
        );
        assert!(
            wrap_dev_shell_command(
                Some(&DevShellConfig::new().with_nix_program("relative/nix")),
                &inner
            )
            .is_err()
        );
        assert!(
            wrap_dev_shell_command(
                Some(&DevShellConfig::new().with_extra_flags(vec!["--command".to_owned()])),
                &inner
            )
            .is_err()
        );
        assert!(wrap_dev_shell_command(Some(&default_cfg), &["omp\nsh".to_owned()]).is_err());
    }

    #[test]
    fn worktree_vcs_kind_branchfs_pijul_serde_and_fail_closed_legacy_builders() {
        assert_eq!(WorktreeVcsKind::default(), WorktreeVcsKind::Git);
        assert_eq!(WorktreeVcsKind::BranchFsPijul.as_str(), "branchfs-pijul");

        let encoded = serde_json::to_string(&WorktreeVcsKind::BranchFsPijul)
            .unwrap_or_else(|err| unreachable!("BranchFsPijul must serialize: {err}"));
        assert_eq!(encoded, "\"branchfs-pijul\"");
        let decoded: WorktreeVcsKind = serde_json::from_str(&encoded)
            .unwrap_or_else(|err| unreachable!("BranchFsPijul must deserialize: {err}"));
        assert_eq!(decoded, WorktreeVcsKind::BranchFsPijul);

        let spec = WorktreeProvisionSpec {
            vcs: WorktreeVcsKind::BranchFsPijul,
            checkout: "/home/brittonr/git/OnixResearch/kiln".to_owned(),
            repository: "onixresearch/kiln".to_owned(),
            slug: "kiln-0123456789ab".to_owned(),
            path: "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/mounts/kiln-0123456789ab"
                .to_owned(),
            branch: None,
            base_revision: None,
        };
        let create_err = build_worktree_create_command(&spec)
            .err()
            .unwrap_or_else(|| unreachable!("legacy create must fail closed for branchfs-pijul"));
        assert_eq!(create_err.class, FailureClass::Rejected);

        let forget_err = build_worktree_forget_command(
            WorktreeVcsKind::BranchFsPijul,
            "/home/brittonr/git/OnixResearch/kiln",
            "kiln-0123456789ab",
            None,
        )
        .err()
        .unwrap_or_else(|| unreachable!("legacy forget must fail closed for branchfs-pijul"));
        assert_eq!(forget_err.class, FailureClass::Rejected);
    }

    #[test]
    fn canonical_branchfs_layout_derives_paths_and_rejects_unsafe_roots() {
        let layout =
            canonical_branchfs_layout("/home/brittonr", "onixresearch/kiln", "kiln-abc123")
                .unwrap_or_else(|err| {
                    unreachable!("canonical branchfs layout must succeed: {err}")
                });
        assert_eq!(
            layout.pijul_repo,
            "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/pijul"
        );
        assert_eq!(
            layout.storage_dir,
            "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/storage"
        );
        assert_eq!(
            layout.mountpoint,
            "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/mounts/kiln-abc123"
        );
        assert_eq!(
            layout.control_socket,
            "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/sockets/kiln-abc123.sock"
        );
        assert_eq!(
            layout.cache_root,
            "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/cache"
        );

        let target_dir = layout
            .cargo_target_dir("kiln-abc123")
            .unwrap_or_else(|err| unreachable!("cargo target dir must build: {err}"));
        assert_eq!(
            target_dir,
            "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/cache/kiln-abc123/cargo-target"
        );
        assert!(
            layout
                .validate(Some("/home/brittonr/git/OnixResearch/kiln"))
                .is_ok()
        );

        // Repository named "git" under canonical .local/state/kiln-branchfs is admitted.
        let git_repo = canonical_branchfs_layout("/home/brittonr", "owner/git", "slug-1")
            .unwrap_or_else(|err| unreachable!("owner/git under kiln-branchfs must pass: {err}"));
        assert_eq!(
            git_repo.mountpoint,
            "/home/brittonr/.local/state/kiln-branchfs/owner/git/mounts/slug-1"
        );

        // Negative cases: /tmp, /var/tmp, ~/git/..., traversal, invalid repo/branch.
        for bad_root in [
            "/tmp/kiln-branchfs",
            "/var/tmp/kiln-branchfs",
            "/private/tmp/kiln-branchfs",
            "/home/brittonr/git/OnixResearch/kiln/.local/state/kiln-branchfs",
            "/home/brittonr/git/branchfs",
            "/home/brittonr/.local/state/../tmp/kiln-branchfs",
            "relative/state",
        ] {
            let err = branchfs_layout_under_root(
                bad_root,
                "onixresearch/kiln",
                "kiln-abc123",
                Some("/home/brittonr/git/OnixResearch/kiln"),
            )
            .err()
            .unwrap_or_else(|| unreachable!("unsafe root {bad_root:?} must be rejected"));
            assert_eq!(err.class, FailureClass::Rejected, "root={bad_root:?}");
        }

        for bad_branch in ["", "../escape", "a/b", "-flag", "has space", "trailing."] {
            let err = canonical_branchfs_layout("/home/brittonr", "onixresearch/kiln", bad_branch)
                .err()
                .unwrap_or_else(|| unreachable!("bad branch {bad_branch:?} must be rejected"));
            assert_eq!(err.class, FailureClass::Rejected, "branch={bad_branch:?}");
        }
    }

    #[test]
    fn branchfs_argv_builders_match_cli_and_forbid_metadata_prefixes() {
        let layout =
            canonical_branchfs_layout("/home/brittonr", "onixresearch/kiln", "kiln-0123456789ab")
                .unwrap_or_else(|err| unreachable!("layout must succeed: {err}"));

        let mount_spec = BranchFsMountSpec {
            base: "/home/brittonr/git/OnixResearch/kiln".to_owned(),
            storage: layout.storage_dir.clone(),
            mountpoint: layout.mountpoint.clone(),
            socket: layout.control_socket.clone(),
            branch: "kiln-0123456789ab".to_owned(),
            fence: 42,
            allow_prefixes: vec![
                "crates/kiln-adapter-herdr".to_owned(),
                "crates/kiln-fleet".to_owned(),
            ],
            quota_bytes: Some(1_073_741_824),
            cache_root: Some(layout.cache_root.clone()),
        };
        let mount_cmd = build_branchfs_mount_command(&mount_spec)
            .unwrap_or_else(|err| unreachable!("mount command must build: {err}"));
        assert_eq!(mount_cmd.program, DEFAULT_BRANCHFS_FUSE_PROGRAM);
        assert_eq!(
            mount_cmd.args,
            vec![
                "mount",
                "--base",
                "/home/brittonr/git/OnixResearch/kiln",
                "--storage",
                "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/storage",
                "--mountpoint",
                "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/mounts/kiln-0123456789ab",
                "--socket",
                "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/sockets/kiln-0123456789ab.sock",
                "--branch",
                "kiln-0123456789ab",
                "--fence",
                "42",
                "--allow",
                "crates/kiln-adapter-herdr",
                "--allow",
                "crates/kiln-fleet",
                "--quota-bytes",
                "1073741824",
                "--cache-root",
                "/home/brittonr/.local/state/kiln-branchfs/onixresearch/kiln/cache",
            ]
        );

        let export_args = branchfs_export_delta_args(
            &layout.control_socket,
            "kiln-0123456789ab",
            &layout.pijul_repo,
            Some("main"),
            Some("feat: wire branchfs"),
        )
        .unwrap_or_else(|err| unreachable!("export-delta args must build: {err}"));
        assert_eq!(
            export_args,
            vec![
                "export-delta",
                "--socket",
                layout.control_socket.as_str(),
                "--branch",
                "kiln-0123456789ab",
                "--pijul-repo",
                layout.pijul_repo.as_str(),
                "--channel",
                "main",
                "--message",
                "feat: wire branchfs",
            ]
        );

        let compose_args = branchfs_compose_args(
            &layout.pijul_repo,
            "staging-42",
            &["HASHAAA111".to_owned(), "HASHBBB222".to_owned()],
            Some("/home/brittonr/git/OnixResearch/kiln"),
        )
        .unwrap_or_else(|err| unreachable!("compose args must build: {err}"));
        assert_eq!(
            compose_args,
            vec![
                "compose",
                "--pijul-repo",
                layout.pijul_repo.as_str(),
                "--staging",
                "staging-42",
                "--changes",
                "HASHAAA111,HASHBBB222",
                "--project-git",
                "/home/brittonr/git/OnixResearch/kiln",
            ]
        );

        let abort_cmd = build_branchfs_abort_command(&layout.control_socket, "kiln-0123456789ab")
            .unwrap_or_else(|err| unreachable!("abort command must build: {err}"));
        assert_eq!(abort_cmd.program, DEFAULT_BRANCHFS_FUSE_PROGRAM);
        assert_eq!(
            abort_cmd.args,
            vec![
                "abort",
                "--socket",
                layout.control_socket.as_str(),
                "--branch",
                "kiln-0123456789ab",
            ]
        );

        // Forbidden --allow prefixes: .git, .pijul, .kiln (any case, nested, or traversal).
        for forbidden in [
            ".git",
            ".git/config",
            ".GIT/hooks",
            "crates/foo/.git",
            ".pijul",
            ".pijul/pristine",
            ".PIJUL",
            ".kiln",
            ".kiln/state",
            "./.git",
            "crates/../.git",
            ".",
            "..",
            "/abs/path",
            "--inject",
            "crates/foo/",
            "crates//foo",
            "",
        ] {
            let mut bad_spec = mount_spec.clone();
            bad_spec.allow_prefixes = vec![forbidden.to_owned()];
            let err = branchfs_mount_args(&bad_spec)
                .err()
                .unwrap_or_else(|| unreachable!("forbidden allow prefix {forbidden:?} must fail"));
            assert_eq!(err.class, FailureClass::Rejected, "prefix={forbidden:?}");
        }

        // Negative cases: fence 0, quota 0, cache_root inside mountpoint, socket inside mountpoint.
        let mut zero_fence = mount_spec.clone();
        zero_fence.fence = 0;
        assert!(branchfs_mount_args(&zero_fence).is_err());

        let mut zero_quota = mount_spec.clone();
        zero_quota.quota_bytes = Some(0);
        assert!(branchfs_mount_args(&zero_quota).is_err());

        let mut on_fuse_cache = mount_spec.clone();
        on_fuse_cache.cache_root = Some(format!("{}/cargo-target", layout.mountpoint));
        assert!(branchfs_mount_args(&on_fuse_cache).is_err());

        let mut in_band_socket = mount_spec;
        in_band_socket.socket = format!("{}/.branchfs_ctl", layout.mountpoint);
        assert!(branchfs_mount_args(&in_band_socket).is_err());

        // Negative cases for compose / export-delta / abort.
        assert!(branchfs_compose_args(&layout.pijul_repo, "staging", &[], None).is_err());
        assert!(
            branchfs_compose_args(
                &layout.pijul_repo,
                "staging",
                &["HASH1,HASH2".to_owned()],
                None
            )
            .is_err()
        );
        assert!(
            branchfs_compose_args(
                &layout.pijul_repo,
                "staging",
                &["HASH1".to_owned()],
                Some(&layout.pijul_repo),
            )
            .is_err()
        );
        assert!(
            branchfs_export_delta_args(
                "/tmp/bad.sock",
                "kiln-0123456789ab",
                &layout.pijul_repo,
                None,
                None,
            )
            .is_err()
        );
        assert!(branchfs_abort_args("/tmp/bad.sock", "kiln-0123456789ab").is_err());
    }
}
