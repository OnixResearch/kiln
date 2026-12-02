//! Bounded secret-file loading and bounded HTTP response draining.

use std::io::Read as _;

/// Maximum bytes read from a secret file before rejecting it fail-closed.
pub const MAX_SECRET_FILE_BYTES: u64 = (crate::settings::MAX_API_KEY_BYTES as u64) + 64;

/// Load and validate a single secret key or bearer token from a file on disk.
///
/// # Errors
/// Returns [`crate::protocol::ZulipError::SecretLoad`] when the file cannot be read,
/// is empty, exceeds [`MAX_SECRET_FILE_BYTES`], or contains invalid whitespace/control chars.
pub fn load_secret_file(
    path: &std::path::Path,
) -> Result<crate::settings::ApiKey, crate::protocol::ZulipError> {
    let file =
        std::fs::File::open(path).map_err(|err| crate::protocol::ZulipError::SecretLoad {
            detail: format!("cannot open secret file `{}`: {err}", path.display()),
        })?;
    let mut raw = String::new();
    let read_bytes = file
        .take(MAX_SECRET_FILE_BYTES + 1)
        .read_to_string(&mut raw)
        .map_err(|err| crate::protocol::ZulipError::SecretLoad {
            detail: format!("cannot read secret file `{}`: {err}", path.display()),
        })?;
    if (read_bytes as u64) > MAX_SECRET_FILE_BYTES {
        return Err(crate::protocol::ZulipError::SecretLoad {
            detail: format!(
                "secret file `{}` exceeds maximum size of {MAX_SECRET_FILE_BYTES} bytes",
                path.display()
            ),
        });
    }
    crate::settings::ApiKey::parse(&raw).map_err(|err| crate::protocol::ZulipError::SecretLoad {
        detail: format!("secret file `{}` invalid: {err}", path.display()),
    })
}

pub(super) fn read_bounded_body(
    resp: ureq::Response,
    max_bytes: u32,
) -> Result<Vec<u8>, crate::protocol::ZulipError> {
    let max_len =
        usize::try_from(max_bytes).map_err(|_| crate::protocol::ZulipError::InvalidInput {
            field: "max_response_bytes",
            detail: "max_response_bytes exceeds addressable range".to_owned(),
        })?;
    let mut buf = Vec::new();
    let cap = u64::from(max_bytes).saturating_add(1);
    resp.into_reader()
        .take(cap)
        .read_to_end(&mut buf)
        .map_err(|err| crate::protocol::ZulipError::Transport {
            detail: format!("failed reading HTTP response body: {err}"),
        })?;
    if buf.len() > max_len {
        return Err(crate::protocol::ZulipError::ResponseTooLarge { max: max_len });
    }
    Ok(buf)
}
