#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use onixos_rescue::{RescueError, load_secret_key_from_file};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct ScopedDir(PathBuf);

impl ScopedDir {
    fn new(tag: &str) -> Result<Self, RescueError> {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "onixos-rescue-it-{tag}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).map_err(|err| RescueError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
        Ok(Self(path))
    }
}

impl Drop for ScopedDir {
    fn drop(&mut self) {
        let _removed = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn keygen_binary_prints_only_public_endpoint_id_and_enforces_no_overwrite()
-> Result<(), RescueError> {
    let dir = ScopedDir::new("keygen-bin")?;
    let key_path = dir.0.join("state").join("iroh-secret.key");
    let bin = env!("CARGO_BIN_EXE_onixos-rescue");

    let first = Command::new(bin)
        .arg("keygen")
        .arg("--out")
        .arg(&key_path)
        .output()
        .map_err(|err| RescueError::Io {
            path: bin.to_owned(),
            detail: err.to_string(),
        })?;
    assert!(first.status.success());
    assert!(first.stderr.is_empty());

    let stdout_first = String::from_utf8(first.stdout).map_err(|err| RescueError::Io {
        path: "stdout".to_owned(),
        detail: err.to_string(),
    })?;
    let printed_id = stdout_first.trim();
    assert_eq!(printed_id.len(), 64);

    let loaded_first = load_secret_key_from_file(&key_path)?;
    assert_eq!(printed_id, loaded_first.public().to_string());

    let secret_hex = fs::read_to_string(&key_path).map_err(|err| RescueError::Io {
        path: key_path.display().to_string(),
        detail: err.to_string(),
    })?;
    assert!(!stdout_first.contains(secret_hex.trim()));

    // Refuses overwrite without --force and leaves existing key intact.
    let second = Command::new(bin)
        .arg("keygen")
        .arg("--out")
        .arg(&key_path)
        .output()
        .map_err(|err| RescueError::Io {
            path: bin.to_owned(),
            detail: err.to_string(),
        })?;
    assert!(!second.status.success());
    assert!(second.stdout.is_empty());
    assert_eq!(
        load_secret_key_from_file(&key_path)?.public(),
        loaded_first.public()
    );

    // Overwrites atomically with --force and prints the rotated public endpoint_id.
    let forced = Command::new(bin)
        .arg("keygen")
        .arg("--out")
        .arg(&key_path)
        .arg("--force")
        .output()
        .map_err(|err| RescueError::Io {
            path: bin.to_owned(),
            detail: err.to_string(),
        })?;
    assert!(forced.status.success());
    let stdout_forced = String::from_utf8(forced.stdout).map_err(|err| RescueError::Io {
        path: "stdout".to_owned(),
        detail: err.to_string(),
    })?;
    let loaded_forced = load_secret_key_from_file(&key_path)?;
    assert_eq!(stdout_forced.trim(), loaded_forced.public().to_string());
    assert_ne!(loaded_forced.public(), loaded_first.public());
    Ok(())
}
