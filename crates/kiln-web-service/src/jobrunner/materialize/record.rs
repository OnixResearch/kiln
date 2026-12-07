use std::io::Read as _;
use std::io::Write as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::fs::OpenOptionsExt as _;

const BINDING_SCHEMA: &str = "kiln.materialization.binding.v2";
pub(super) const INPUTS: &str = kiln_review_core::projection::materialization::INPUTS_DIRECTORY;
pub(super) const OVERLAYS: &str = kiln_review_core::projection::materialization::OVERLAYS_DIRECTORY;
pub(super) const PREPARING_PREFIX: &str = ".preparing-";
/// Largest binding record read back.
const MAX_BINDING_BYTES: u64 = 4_096;
/// Maximum unique preparing-directory suffix attempts before failing closed.
const MAX_PREPARING_ATTEMPTS: u32 = 64;
pub(super) const PRIVATE_DIRECTORY: u32 = 0o700;

fn default_none<T>() -> Option<T> {
    None
}

/// What a published input or overlay directory was prepared for. An overlay
/// records the whole dispatch pin of its attempt.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub(super) schema: String,
    pub(super) manifest: kiln_types::ContentId,
    pub(super) input: kiln_types::ContentId,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub(super) overlay: Option<kiln_review_core::projection::materialization::WorkspacePin>,
}

impl Binding {
    pub(super) fn input(
        plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    ) -> Self {
        Self {
            schema: BINDING_SCHEMA.into(),
            manifest: plan.manifest().clone(),
            input: plan.input_identity().clone(),
            overlay: None,
        }
    }
}

/// Whether `directory` is published with exactly `expected`. A directory or
/// binding without its counterpart, or a different binding, is refused.
pub(super) fn is_bound(
    directory: &std::path::Path,
    binding_path: &std::path::Path,
    expected: &Binding,
    what: &str,
) -> Result<bool, String> {
    let is_present = directory_exists(directory)?;
    let binding = read_binding(binding_path)?;
    match (is_present, binding) {
        (true, Some(found)) if &found == expected => Ok(true),
        (true, Some(_)) => Err(format!(
            "the {what} directory is bound to another plan; it is neither reused nor overwritten"
        )),
        (true, None) => Err(format!(
            "the {what} directory has no binding; it is neither reused nor overwritten"
        )),
        (false, Some(_)) => Err(format!(
            "the {what} binding has no directory; reconcile before preparing"
        )),
        (false, None) => Ok(false),
    }
}

fn directory_exists(path: &std::path::Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err("a materialization path is not a directory".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

pub(super) fn read_binding(path: &std::path::Path) -> Result<Option<Binding>, String> {
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BINDING_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_BINDING_BYTES {
        return Err("a materialization binding exceeds its bound".into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "a materialization binding is malformed".into())
}

/// An owned private child directory of the store, created when absent.
pub(super) fn private_child(
    store: &std::path::Path,
    name: &str,
) -> Result<std::path::PathBuf, String> {
    let child = store.join(name);
    match std::fs::DirBuilder::new()
        .mode(PRIVATE_DIRECTORY)
        .create(&child)
    {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.to_string()),
    }
    crate::worker::files::owned_directory(&child)?;
    Ok(child)
}

/// A fresh preparing directory; an earlier interrupted one is never adopted.
pub(super) fn preparing_directory(
    parent: &std::path::Path,
    name: &str,
    now_unix_s: u64,
) -> Result<std::path::PathBuf, String> {
    let pid = std::process::id();
    for attempt in 0..MAX_PREPARING_ATTEMPTS {
        let path = parent.join(format!(
            "{PREPARING_PREFIX}{name}-{pid}-{now_unix_s}-{attempt}"
        ));
        match std::fs::DirBuilder::new()
            .mode(PRIVATE_DIRECTORY)
            .create(&path)
        {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("could not allocate a fresh preparing directory within attempt bound".into())
}

/// Move a complete preparing directory into place without replacing anything,
/// then record its binding. A crash in between leaves an unbound directory,
/// which later preparation refuses rather than adopts.
pub(super) fn publish(
    preparing: &std::path::Path,
    published: &std::path::Path,
    binding_path: &std::path::Path,
    binding: &Binding,
) -> Result<(), String> {
    if let Err(error) = nix::fcntl::renameat2(
        nix::fcntl::AT_FDCWD,
        preparing,
        nix::fcntl::AT_FDCWD,
        published,
        nix::fcntl::RenameFlags::RENAME_NOREPLACE,
    ) {
        return Err(super::fsops::discard_with_error(
            preparing,
            format!("publishing a materialization failed: {error}"),
        ));
    }
    let bytes = serde_json::to_vec(binding).map_err(|error| error.to_string())?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(binding_path)
        .map_err(|error| error.to_string())?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| error.to_string())
}
