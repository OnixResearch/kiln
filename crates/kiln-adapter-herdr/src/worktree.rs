//! Pure Git and Jujutsu worktree hygiene, canonical ephemeral paths, command
//! argument builders, and optional hermetic `nix develop` dev-shell wrapping.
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
/// Default `nix` executable name when wrapping worker launches in `nix develop`.
pub const DEFAULT_NIX_PROGRAM: &str = "nix";
/// Maximum byte length of an ephemeral worktree/workspace slug.
pub const MAX_WORKTREE_SLUG_BYTES: usize = 64;
/// Maximum byte length of a Jujutsu revision token passed to `--revision`.
pub const MAX_JJ_REVISION_BYTES: usize = 128;
/// Maximum number of extra flags passed to `nix develop` before `--command`.
pub const MAX_DEV_SHELL_FLAGS: usize = 16;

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
    if path.contains("/.local/state/worktrees/") || path.ends_with("/.local/state/worktrees") {
        return false;
    }
    path.split('/').any(|segment| segment == "git")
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

/// Build a typed VCS create command (`git` or `jj`) from [`WorktreeProvisionSpec`].
///
/// # Errors
/// Returns `FailureClass::Rejected` if the spec is incomplete or violates
/// worktree hygiene.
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
    }
}

/// Build a typed VCS teardown command (`git worktree remove` or `jj workspace forget`).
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
}
