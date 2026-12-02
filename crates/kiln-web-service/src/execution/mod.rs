pub(crate) mod runner;
#[cfg(test)]
mod tests;

pub use self::runner::preflight;

// r[impl kiln.web.developer_loop.workers]
/// Reviewed Linux namespace policy. This is defense in depth for trusted CI,
/// not a claim that arbitrary hostile programs are confined.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IsolationPolicy {
    pub bubblewrap: std::path::PathBuf,
    pub probe_program: std::path::PathBuf,
    pub read_only_mounts: Vec<std::path::PathBuf>,
    /// Explicit operator-reviewed data roots. They are bound read-only into
    /// the sandbox and never replace runtime or service-credential mounts.
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub read_only_data_mounts: Vec<std::path::PathBuf>,
    /// Optional operator-reviewed roots for data mounts. Omitted keeps the
    /// narrow default roots; an explicit list may extend them within reviewed
    /// data families.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub read_only_data_mount_roots: Option<Vec<std::path::PathBuf>>,
    pub network: NetworkPolicy,
    pub cpu_seconds: u64,
    pub address_space_bytes: u64,
    pub maximum_file_bytes: u64,
    pub maximum_open_files: u64,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPolicy {
    Deny,
    Host,
}

pub(crate) struct ObservationMount<'a> {
    pub executable: &'a std::path::Path,
    pub arguments: &'a [std::ffi::OsString],
    pub directory: &'a std::path::Path,
}

const MAX_DATA_MOUNTS: usize = 4;
const MAX_DATA_MOUNT_ROOTS: usize = 4;
const DEFAULT_DATA_MOUNT_ROOTS: &[&str] = &["/srv", "/var/lib/kiln"];
const DATA_MOUNT_ROOT_FAMILIES: &[&str] = &["/srv", "/home", "/mnt", "/opt", "/var/lib/kiln"];

fn default_none<T>() -> Option<T> {
    None
}

pub(super) fn clean_path(path: &std::path::Path) -> bool {
    path.is_absolute()
        && path.components().all(|component| {
            matches!(
                component,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            )
        })
        && path != std::path::Path::new("/")
}

pub(super) fn default_data_mount_roots() -> Vec<std::path::PathBuf> {
    DEFAULT_DATA_MOUNT_ROOTS
        .iter()
        .map(std::path::PathBuf::from)
        .collect()
}

pub(super) fn data_mount_root_allowed(root: &std::path::Path) -> bool {
    DATA_MOUNT_ROOT_FAMILIES
        .iter()
        .any(|family| root == std::path::Path::new(family) || root.starts_with(family))
}

pub(super) fn data_mount_allowed(path: &std::path::Path, roots: &[std::path::PathBuf]) -> bool {
    clean_path(path)
        && roots
            .iter()
            .any(|root| path == root || path.starts_with(root))
}

impl IsolationPolicy {
    pub(super) fn data_mount_roots(&self) -> Vec<std::path::PathBuf> {
        self.read_only_data_mount_roots
            .clone()
            .unwrap_or_else(default_data_mount_roots)
    }

    pub fn admit(&self) -> Result<(), String> {
        let clean = |p: &std::path::Path| {
            p.is_absolute()
                && p.components().all(|c| {
                    matches!(
                        c,
                        std::path::Component::RootDir | std::path::Component::Normal(_)
                    )
                })
        };
        let roots = self.data_mount_roots();
        let mut mounts = std::collections::BTreeSet::new();
        let mut data_roots = std::collections::BTreeSet::new();
        if roots.is_empty()
            || roots.len() > MAX_DATA_MOUNT_ROOTS
            || roots.iter().any(|root| {
                !clean_path(root) || !data_mount_root_allowed(root) || !data_roots.insert(root)
            })
            || !clean(&self.bubblewrap)
            || !clean(&self.probe_program)
            || !self
                .read_only_mounts
                .iter()
                .any(|mount| self.probe_program.starts_with(mount))
            || self.read_only_mounts.is_empty()
            || self.read_only_mounts.len() > 16
            || self.read_only_mounts.iter().any(|p| {
                !clean(p)
                    || !["/nix/store", "/usr", "/bin", "/lib", "/lib64"]
                        .iter()
                        .any(|root| p == std::path::Path::new(root))
                    || !mounts.insert(p)
            })
            || self.read_only_data_mounts.len() > MAX_DATA_MOUNTS
            || {
                let mut data = std::collections::BTreeSet::new();
                self.read_only_data_mounts
                    .iter()
                    .any(|p| !data_mount_allowed(p, &roots) || !data.insert(p))
            }
            || self.cpu_seconds == 0
            || self.cpu_seconds > 86_400
            || self.address_space_bytes < 16_777_216
            || self.address_space_bytes > 1_099_511_627_776
            || self.maximum_file_bytes == 0
            || self.maximum_file_bytes > 1_099_511_627_776
            || self.maximum_open_files < 16
            || self.maximum_open_files > 65_536
        {
            return Err("isolation policy outside reviewed bounds".into());
        }
        Ok(())
    }
}
