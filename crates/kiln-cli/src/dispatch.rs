//! Sibling binary resolution and subprocess delegation for unified `kiln` subcommands.
//!
//! Candidate ordering is pure in [`resolve_sibling_candidates`]; process
//! spawning and exit-code forwarding stay in [`run_delegated`].

/// Resolve candidate executable paths for `binary_name`: first beside
/// `current_exe`, then bare `binary_name` for `PATH` lookup.
pub(crate) fn resolve_sibling_candidates(
    current_exe: Option<&std::path::Path>,
    binary_name: &str,
) -> Vec<std::path::PathBuf> {
    if binary_name.is_empty() {
        return Vec::new();
    }
    let mut candidates = Vec::with_capacity(2);
    if let Some(exe) = current_exe
        && let Some(dir) = exe.parent()
        && !dir.as_os_str().is_empty()
    {
        candidates.push(dir.join(binary_name));
    }
    let bare = std::path::PathBuf::from(binary_name);
    if !candidates.contains(&bare) {
        candidates.push(bare);
    }
    candidates
}

/// Execute `binary_name` with inherited stdio, preferring a sibling binary beside
/// `current_exe` and falling back to `PATH`.
pub(crate) fn run_delegated(
    current_exe: Option<&std::path::Path>,
    binary_name: &str,
    args: &[String],
) -> Result<i32, String> {
    let candidates = resolve_sibling_candidates(current_exe, binary_name);
    for candidate in candidates {
        match std::process::Command::new(&candidate)
            .args(args)
            .stdin(std::process::Stdio::inherit())
            .stdout(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit())
            .status()
        {
            Ok(status) => return Ok(exit_code_from_status(status)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!(
                    "failed to execute '{}': {error}",
                    candidate.display()
                ));
            }
        }
    }
    Err(format!(
        "could not find '{binary_name}' beside kiln or on PATH"
    ))
}

fn exit_code_from_status(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal().map_or(1, |signal| 128 + signal)
    }
    #[cfg(not(unix))]
    {
        1
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn resolve_sibling_candidates_prefers_current_exe_directory_then_path() {
        let candidates = super::resolve_sibling_candidates(
            Some(std::path::Path::new("/usr/local/bin/kiln")),
            "kiln-fleet",
        );
        assert_eq!(
            candidates,
            vec![
                std::path::PathBuf::from("/usr/local/bin/kiln-fleet"),
                std::path::PathBuf::from("kiln-fleet"),
            ]
        );
    }

    #[test]
    fn resolve_sibling_candidates_falls_back_to_bare_name_without_current_exe() {
        assert_eq!(
            super::resolve_sibling_candidates(None, "kiln-fleet"),
            vec![std::path::PathBuf::from("kiln-fleet")]
        );
        assert_eq!(
            super::resolve_sibling_candidates(Some(std::path::Path::new("kiln")), "kiln-fleet"),
            vec![std::path::PathBuf::from("kiln-fleet")]
        );
        assert!(
            super::resolve_sibling_candidates(Some(std::path::Path::new("/bin/kiln")), "")
                .is_empty()
        );
    }

    #[test]
    fn run_delegated_reports_missing_binary_clearly() -> Result<(), String> {
        let missing = "kiln-nonexistent-binary-for-test";
        let result = super::run_delegated(
            Some(std::path::Path::new("/nonexistent/dir/kiln")),
            missing,
            &["--help".to_owned()],
        );
        let Err(message) = result else {
            return Err(format!("expected missing binary error, got {result:?}"));
        };
        assert!(message.contains(missing), "{message}");
        assert!(message.contains("beside kiln or on PATH"), "{message}");
        Ok(())
    }
}
