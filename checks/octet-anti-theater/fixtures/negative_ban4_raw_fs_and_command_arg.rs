// Negative fixture for Ban 4: raw std::fs and raw Command::arg outside audited capability crates.
use std::process::Command;

pub fn bad_raw_fs_and_cmd(user_path: &str, untrusted_ref: &str) -> std::io::Result<Vec<u8>> {
    let _ = Command::new("git").arg(untrusted_ref).status()?;
    std::fs::read(user_path)
}
