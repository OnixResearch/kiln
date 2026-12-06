//! Process-boundary environment handles captured once in `fn main()`.

use std::os::unix::fs::PermissionsExt;

/// Process environment snapshot captured once in `fn main()`.
#[derive(Clone, Debug)]
pub(crate) struct ProcessContext {
    pub(crate) current_exe: Option<std::path::PathBuf>,
    pub(crate) current_dir: Result<std::path::PathBuf, String>,
    pub(crate) path_var: Option<std::ffi::OsString>,
    pub(crate) mantle_store: Option<std::path::PathBuf>,
    pub(crate) mantle_state: Option<std::path::PathBuf>,
}

impl ProcessContext {
    pub(crate) fn current_dir(&self) -> Result<&std::path::Path, &str> {
        match &self.current_dir {
            Ok(path) => Ok(path.as_path()),
            Err(message) => Err(message.as_str()),
        }
    }

    pub(crate) fn find_executable_on_path(&self, name: &str) -> Option<std::path::PathBuf> {
        let path_var = self.path_var.as_deref()?;
        for dir in std::env::split_paths(path_var) {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

pub(crate) fn is_executable_file(path: &std::path::Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}
