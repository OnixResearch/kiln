//! Systemd AF_UNIX credential socket protocol parsing, `/proc/<pid>/cgroup`
//! unit extraction, and fail-closed peer identity verification.
//!
//! Pure functional core: zero I/O, zero `std::os::unix`.

use std::fmt;

/// Maximum byte length accepted for a systemd abstract peer socket address.
pub const MAX_PEER_ADDR_BYTES: usize = 256;

/// Maximum byte length accepted for a fallback newline-delimited request line.
pub const MAX_FALLBACK_LINE_BYTES: usize = 512;

/// Maximum length of a systemd unit name (`UNIT_NAME_MAX` in systemd).
pub const MAX_UNIT_NAME_LEN: usize = 256;

/// Maximum length of a systemd credential name (`CREDENTIAL_NAME_MAX` in systemd).
pub const MAX_CREDENTIAL_NAME_LEN: usize = 64;

/// Maximum length of the hexadecimal connection ID in a systemd abstract peer address.
pub const MAX_CONN_ID_LEN: usize = 64;

const VALID_UNIT_SUFFIXES: &[&str] = &[
    ".service",
    ".socket",
    ".timer",
    ".mount",
    ".automount",
    ".path",
    ".swap",
    ".scope",
    ".slice",
    ".target",
    ".device",
];

/// Transport framing used by a connecting client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestProtocol {
    /// Native systemd `LoadCredential=` abstract peer address (`\0<hex>/unit/<unit>/<cred>`).
    SystemdAbstractAddress,
    /// Newline-delimited fallback line protocol (`<unit> <cred>\n`) for direct CLI/testing clients.
    FallbackLine,
}

/// Validated credential request parsed from a peer connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialRequest {
    pub unit: String,
    pub credential_name: String,
    pub connection_id: Option<String>,
    pub protocol: RequestProtocol,
}

/// Metadata extracted about the connecting local peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerIdentity {
    pub uid: u32,
    pub gid: u32,
    pub pid: Option<u32>,
    pub cgroup_unit: Option<String>,
}

/// Authorization policy used to cross-check the peer's OS identity against the
/// requested systemd unit name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerVerificationPolicy {
    /// Production systemd policy:
    /// - If the peer belongs to a `.service` cgroup, that cgroup MUST match the requested unit
    ///   (even for UID 0, preventing cross-service impersonation by root services).
    /// - If the peer has no `.service` cgroup (e.g., PID 1 systemd manager in `/init.scope`),
    ///   only UID 0 is permitted.
    StrictSystemd,
    /// Controlled policy for user-session systemd or local non-root test harnesses:
    /// - If the peer belongs to a `.service` cgroup, that cgroup MUST match the requested unit.
    /// - Otherwise, UID 0 or `allowed_uid` is permitted.
    AllowUid { allowed_uid: u32 },
}

/// Errors produced while parsing or verifying a credential request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    EmptyInput,
    OversizedInput {
        actual: usize,
        max: usize,
    },
    InvalidUtf8,
    EmbeddedNul,
    InvalidAddressStructure,
    InvalidConnectionId,
    InvalidEscapeSequence,
    PathTraversal,
    InvalidUnitName,
    InvalidCredentialName,
    MalformedFallbackRequest,
    PeerUnauthorized {
        requested_unit: String,
        peer_uid: u32,
        peer_cgroup_unit: Option<String>,
    },
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "credential request input is empty"),
            Self::OversizedInput { actual, max } => {
                write!(
                    f,
                    "credential request input too large ({actual} > {max} bytes)"
                )
            }
            Self::InvalidUtf8 => write!(f, "credential request contains invalid UTF-8"),
            Self::EmbeddedNul => write!(f, "credential request contains embedded NUL byte"),
            Self::InvalidAddressStructure => {
                write!(
                    f,
                    "systemd peer address must match \\0<hex>/unit/<unit>/<credential>"
                )
            }
            Self::InvalidConnectionId => {
                write!(
                    f,
                    "systemd peer address connection id must be non-empty hex"
                )
            }
            Self::InvalidEscapeSequence => {
                write!(f, "invalid systemd-escape sequence in identifier")
            }
            Self::PathTraversal => write!(f, "path traversal sequence rejected"),
            Self::InvalidUnitName => write!(f, "invalid systemd unit name"),
            Self::InvalidCredentialName => write!(f, "invalid systemd credential name"),
            Self::MalformedFallbackRequest => {
                write!(
                    f,
                    "fallback request must match '<unit_name> <credential_name>'"
                )
            }
            Self::PeerUnauthorized {
                requested_unit,
                peer_uid,
                peer_cgroup_unit,
            } => write!(
                f,
                "peer uid={peer_uid} cgroup={peer_cgroup_unit:?} is not authorized for unit '{requested_unit}'"
            ),
        }
    }
}

impl std::error::Error for ProtocolError {}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Unescapes systemd `\xHH` C-style hex escape sequences while strictly
/// rejecting malformed escapes, control characters, NUL bytes, and path
/// separators (`/` or `\`).
pub fn unescape_systemd_name(raw: &str) -> Result<String, ProtocolError> {
    let mut bytes = raw.bytes();
    let mut out = Vec::with_capacity(raw.len());

    while let Some(b) = bytes.next() {
        if b == b'\\' {
            let Some(marker) = bytes.next() else {
                return Err(ProtocolError::InvalidEscapeSequence);
            };
            if marker != b'x' {
                return Err(ProtocolError::InvalidEscapeSequence);
            }
            let (Some(hi_byte), Some(lo_byte)) = (bytes.next(), bytes.next()) else {
                return Err(ProtocolError::InvalidEscapeSequence);
            };
            let (Some(hi), Some(lo)) = (decode_hex_nibble(hi_byte), decode_hex_nibble(lo_byte))
            else {
                return Err(ProtocolError::InvalidEscapeSequence);
            };
            let decoded = (hi << 4) | lo;
            if decoded == 0 {
                return Err(ProtocolError::EmbeddedNul);
            }
            if decoded == b'/' || decoded == b'\\' {
                return Err(ProtocolError::PathTraversal);
            }
            if decoded < 0x20 || decoded == 0x7f {
                return Err(ProtocolError::InvalidEscapeSequence);
            }
            out.push(decoded);
        } else {
            if b == 0 {
                return Err(ProtocolError::EmbeddedNul);
            }
            if b < 0x20 || b == 0x7f {
                return Err(ProtocolError::InvalidEscapeSequence);
            }
            out.push(b);
        }
    }

    String::from_utf8(out).map_err(|_| ProtocolError::InvalidUtf8)
}

/// Validates and unescapes a systemd unit name (e.g. `vaultwarden.service`,
/// `my\x2dapp.service`, `worker@node-1.service`).
pub fn validate_unit_name(raw: &str) -> Result<String, ProtocolError> {
    if raw.is_empty() {
        return Err(ProtocolError::InvalidUnitName);
    }
    if raw.len() > MAX_UNIT_NAME_LEN {
        return Err(ProtocolError::OversizedInput {
            actual: raw.len(),
            max: MAX_UNIT_NAME_LEN,
        });
    }

    let unescaped = unescape_systemd_name(raw)?;
    if unescaped.is_empty() || unescaped.len() > MAX_UNIT_NAME_LEN {
        return Err(ProtocolError::InvalidUnitName);
    }
    if unescaped == "." || unescaped == ".." || unescaped.contains("..") {
        return Err(ProtocolError::PathTraversal);
    }
    if unescaped.contains('/') || unescaped.contains('\\') {
        return Err(ProtocolError::PathTraversal);
    }
    if unescaped.starts_with('.') || unescaped.starts_with('-') {
        return Err(ProtocolError::InvalidUnitName);
    }
    if !unescaped
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '.' | '@' | '-'))
    {
        return Err(ProtocolError::InvalidUnitName);
    }

    let has_valid_suffix = VALID_UNIT_SUFFIXES.iter().any(|suffix| {
        unescaped
            .strip_suffix(suffix)
            .is_some_and(|stem| !stem.is_empty())
    });
    if !has_valid_suffix {
        return Err(ProtocolError::InvalidUnitName);
    }

    Ok(unescaped)
}

/// Validates and unescapes a systemd credential name (e.g. `admin_token`, `db.password`).
pub fn validate_credential_name(raw: &str) -> Result<String, ProtocolError> {
    if raw.is_empty() {
        return Err(ProtocolError::InvalidCredentialName);
    }
    if raw.len() > MAX_CREDENTIAL_NAME_LEN {
        return Err(ProtocolError::OversizedInput {
            actual: raw.len(),
            max: MAX_CREDENTIAL_NAME_LEN,
        });
    }

    let unescaped = unescape_systemd_name(raw)?;
    if unescaped.is_empty() || unescaped.len() > MAX_CREDENTIAL_NAME_LEN {
        return Err(ProtocolError::InvalidCredentialName);
    }
    if unescaped == "." || unescaped == ".." || unescaped.contains("..") {
        return Err(ProtocolError::PathTraversal);
    }
    if unescaped.contains('/') || unescaped.contains('\\') {
        return Err(ProtocolError::PathTraversal);
    }
    if unescaped.starts_with('.') {
        return Err(ProtocolError::InvalidCredentialName);
    }
    if !unescaped
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(ProtocolError::InvalidCredentialName);
    }

    Ok(unescaped)
}

/// Parses a systemd AF_UNIX peer abstract socket address of the form:
/// `\0<hex_id>/unit/<unit_name>/<credential_name>` (or without the leading `\0`,
/// as returned by `SocketAddr::as_abstract_name()`).
pub fn parse_systemd_peer_address(raw: &[u8]) -> Result<CredentialRequest, ProtocolError> {
    if raw.is_empty() {
        return Err(ProtocolError::EmptyInput);
    }
    if raw.len() > MAX_PEER_ADDR_BYTES {
        return Err(ProtocolError::OversizedInput {
            actual: raw.len(),
            max: MAX_PEER_ADDR_BYTES,
        });
    }

    // Strip at most one leading NUL byte (abstract namespace prefix).
    let body = raw.strip_prefix(&[0u8]).unwrap_or(raw);
    if body.is_empty() {
        return Err(ProtocolError::EmptyInput);
    }
    if body.contains(&0u8) {
        return Err(ProtocolError::EmbeddedNul);
    }

    let text = std::str::from_utf8(body).map_err(|_| ProtocolError::InvalidUtf8)?;
    let mut parts = text.split('/');
    let (Some(conn_id), Some(kind), Some(unit_raw), Some(cred_raw), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(ProtocolError::InvalidAddressStructure);
    };

    if conn_id.is_empty()
        || conn_id.len() > MAX_CONN_ID_LEN
        || !conn_id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(ProtocolError::InvalidConnectionId);
    }
    if kind != "unit" {
        return Err(ProtocolError::InvalidAddressStructure);
    }

    let unit = validate_unit_name(unit_raw)?;
    let credential_name = validate_credential_name(cred_raw)?;

    Ok(CredentialRequest {
        unit,
        credential_name,
        connection_id: Some(conn_id.to_owned()),
        protocol: RequestProtocol::SystemdAbstractAddress,
    })
}

/// Parses a fallback newline-delimited credential request line of the form:
/// `<unit_name> <credential_name>\n`.
pub fn parse_fallback_request_line(line: &str) -> Result<CredentialRequest, ProtocolError> {
    if line.is_empty() {
        return Err(ProtocolError::EmptyInput);
    }
    if line.len() > MAX_FALLBACK_LINE_BYTES {
        return Err(ProtocolError::OversizedInput {
            actual: line.len(),
            max: MAX_FALLBACK_LINE_BYTES,
        });
    }
    if line.as_bytes().contains(&0u8) {
        return Err(ProtocolError::EmbeddedNul);
    }

    let trimmed = line.strip_suffix('\n').unwrap_or(line);
    let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
    if trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(ProtocolError::MalformedFallbackRequest);
    }

    let mut parts = trimmed.split(' ');
    let (Some(unit_raw), Some(cred_raw), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(ProtocolError::MalformedFallbackRequest);
    };
    if unit_raw.is_empty() || cred_raw.is_empty() {
        return Err(ProtocolError::MalformedFallbackRequest);
    }

    let unit = validate_unit_name(unit_raw)?;
    let credential_name = validate_credential_name(cred_raw)?;

    Ok(CredentialRequest {
        unit,
        credential_name,
        connection_id: None,
        protocol: RequestProtocol::FallbackLine,
    })
}

/// Extracts the deepest `*.service` systemd unit name from `/proc/<pid>/cgroup`
/// contents (preferring cgroupv2 `0::<path>`, with fallback to `name=systemd:`).
pub fn parse_proc_cgroup_unit(content: &str) -> Option<String> {
    let mut v2_path: Option<&str> = None;
    let mut legacy_systemd_path: Option<&str> = None;

    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(path) = trimmed.strip_prefix("0::") {
            v2_path = Some(path);
            break;
        }
        let mut fields = trimmed.splitn(3, ':');
        let (_hier, controllers, path) = (fields.next()?, fields.next()?, fields.next()?);
        if controllers == "name=systemd" {
            legacy_systemd_path = Some(path);
        }
    }

    let path = v2_path.or(legacy_systemd_path)?;
    for segment in path.split('/').rev() {
        if segment.ends_with(".service") {
            if let Ok(valid_unit) = validate_unit_name(segment) {
                return Some(valid_unit);
            }
            return None;
        }
    }

    None
}

/// Verifies that the connecting OS peer is authorized to request credentials
/// for `request.unit` under `policy`.
pub fn verify_peer_identity(
    request: &CredentialRequest,
    peer: &PeerIdentity,
    policy: PeerVerificationPolicy,
) -> Result<(), ProtocolError> {
    // Defense-in-depth: if the peer is confined to a specific `.service` cgroup,
    // it may ONLY request credentials for that exact service — even if UID 0.
    if let Some(ref cgroup_unit) = peer.cgroup_unit {
        if cgroup_unit == &request.unit {
            return Ok(());
        }
        return Err(ProtocolError::PeerUnauthorized {
            requested_unit: request.unit.clone(),
            peer_uid: peer.uid,
            peer_cgroup_unit: Some(cgroup_unit.clone()),
        });
    }

    // Peer is not inside a `.service` cgroup (e.g. PID 1 systemd manager in `/init.scope`).
    match policy {
        PeerVerificationPolicy::StrictSystemd => {
            if peer.uid == 0 {
                Ok(())
            } else {
                Err(ProtocolError::PeerUnauthorized {
                    requested_unit: request.unit.clone(),
                    peer_uid: peer.uid,
                    peer_cgroup_unit: None,
                })
            }
        }
        PeerVerificationPolicy::AllowUid { allowed_uid } => {
            if peer.uid == 0 || peer.uid == allowed_uid {
                Ok(())
            } else {
                Err(ProtocolError::PeerUnauthorized {
                    requested_unit: request.unit.clone(),
                    peer_uid: peer.uid,
                    peer_cgroup_unit: None,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_systemd_peer_address_with_leading_nul() {
        let raw = b"\x000123456789abcdef/unit/vaultwarden.service/admin_token";
        let req = parse_systemd_peer_address(raw);
        assert_eq!(
            req,
            Ok(CredentialRequest {
                unit: "vaultwarden.service".to_owned(),
                credential_name: "admin_token".to_owned(),
                connection_id: Some("0123456789abcdef".to_owned()),
                protocol: RequestProtocol::SystemdAbstractAddress,
            })
        );
    }

    #[test]
    fn parse_valid_systemd_peer_address_without_leading_nul() {
        let raw = b"deadbeef00112233/unit/worker@node-1.service/db.password";
        let req = parse_systemd_peer_address(raw);
        assert_eq!(
            req,
            Ok(CredentialRequest {
                unit: "worker@node-1.service".to_owned(),
                credential_name: "db.password".to_owned(),
                connection_id: Some("deadbeef00112233".to_owned()),
                protocol: RequestProtocol::SystemdAbstractAddress,
            })
        );
    }

    #[test]
    fn parse_escaped_systemd_unit_name() {
        let raw = b"\0abcdef01/unit/my\\x2dapp.service/api\\x5fkey";
        let req = parse_systemd_peer_address(raw);
        assert_eq!(
            req,
            Ok(CredentialRequest {
                unit: "my-app.service".to_owned(),
                credential_name: "api_key".to_owned(),
                connection_id: Some("abcdef01".to_owned()),
                protocol: RequestProtocol::SystemdAbstractAddress,
            })
        );
    }

    #[test]
    fn reject_malformed_and_traversal_peer_addresses() {
        // Empty
        assert_eq!(
            parse_systemd_peer_address(b""),
            Err(ProtocolError::EmptyInput)
        );
        assert_eq!(
            parse_systemd_peer_address(b"\0"),
            Err(ProtocolError::EmptyInput)
        );

        // Embedded NUL
        assert_eq!(
            parse_systemd_peer_address(b"\0abcd/unit/a.service/tok\0en"),
            Err(ProtocolError::EmbeddedNul)
        );

        // Escaped NUL or slash traversal
        assert_eq!(
            parse_systemd_peer_address(b"\0abcd/unit/a.service/.."),
            Err(ProtocolError::PathTraversal)
        );
        assert_eq!(
            parse_systemd_peer_address(b"\0abcd/unit/a.service/foo\\x2fbar"),
            Err(ProtocolError::PathTraversal)
        );
        assert_eq!(
            parse_systemd_peer_address(b"\0abcd/unit/..foo.service/tok"),
            Err(ProtocolError::PathTraversal)
        );
        assert_eq!(
            parse_systemd_peer_address(b"\0abcd/unit/a.service/tok/extra"),
            Err(ProtocolError::InvalidAddressStructure)
        );

        // Non-hex connection id
        assert_eq!(
            parse_systemd_peer_address(b"\0not-hex!/unit/a.service/tok"),
            Err(ProtocolError::InvalidConnectionId)
        );

        // Wrong middle segment
        assert_eq!(
            parse_systemd_peer_address(b"\0abcd/service/a.service/tok"),
            Err(ProtocolError::InvalidAddressStructure)
        );

        // Missing unit suffix
        assert_eq!(
            parse_systemd_peer_address(b"\0abcd/unit/vaultwarden/tok"),
            Err(ProtocolError::InvalidUnitName)
        );

        // Empty credential name
        assert_eq!(
            parse_systemd_peer_address(b"\0abcd/unit/a.service/"),
            Err(ProtocolError::InvalidCredentialName)
        );

        // Bad escape sequence
        assert_eq!(
            parse_systemd_peer_address(b"\0abcd/unit/a\\xZZ.service/tok"),
            Err(ProtocolError::InvalidEscapeSequence)
        );

        // Oversized input
        let huge = vec![b'a'; MAX_PEER_ADDR_BYTES + 1];
        assert!(matches!(
            parse_systemd_peer_address(&huge),
            Err(ProtocolError::OversizedInput { .. })
        ));

        // Oversized credential name
        let long_cred = format!(
            "\0abcd/unit/a.service/{}",
            "k".repeat(MAX_CREDENTIAL_NAME_LEN + 1)
        );
        assert!(matches!(
            parse_systemd_peer_address(long_cred.as_bytes()),
            Err(ProtocolError::OversizedInput { .. })
        ));
    }

    #[test]
    fn parse_fallback_request_lines() {
        assert_eq!(
            parse_fallback_request_line("vaultwarden.service admin_token\n"),
            Ok(CredentialRequest {
                unit: "vaultwarden.service".to_owned(),
                credential_name: "admin_token".to_owned(),
                connection_id: None,
                protocol: RequestProtocol::FallbackLine,
            })
        );
        assert_eq!(
            parse_fallback_request_line("vaultwarden.service admin_token\r\n"),
            Ok(CredentialRequest {
                unit: "vaultwarden.service".to_owned(),
                credential_name: "admin_token".to_owned(),
                connection_id: None,
                protocol: RequestProtocol::FallbackLine,
            })
        );
        assert!(parse_fallback_request_line("vaultwarden.service").is_err());
        assert!(parse_fallback_request_line("vaultwarden.service a b").is_err());
        assert!(parse_fallback_request_line("vaultwarden.service ../etc/passwd").is_err());
    }

    #[test]
    fn parse_proc_cgroup_v2_paths() {
        assert_eq!(
            parse_proc_cgroup_unit("0::/system.slice/vaultwarden.service\n"),
            Some("vaultwarden.service".to_owned())
        );
        assert_eq!(
            parse_proc_cgroup_unit("0::/system.slice/system-foo.slice/bar.service\n"),
            Some("bar.service".to_owned())
        );
        assert_eq!(
            parse_proc_cgroup_unit(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/my-app.service\n"
            ),
            Some("my-app.service".to_owned())
        );
        assert_eq!(
            parse_proc_cgroup_unit("0::/system.slice/vaultwarden.service/control\n"),
            Some("vaultwarden.service".to_owned())
        );
        assert_eq!(parse_proc_cgroup_unit("0::/init.scope\n"), None);
        assert_eq!(parse_proc_cgroup_unit(""), None);
        // Reject traversal in forged cgroup path
        assert_eq!(
            parse_proc_cgroup_unit("0::/system.slice/..evil.service\n"),
            None
        );
    }

    #[test]
    fn verify_peer_identity_strict_and_defense_in_depth() {
        let req = CredentialRequest {
            unit: "vaultwarden.service".to_owned(),
            credential_name: "admin_token".to_owned(),
            connection_id: Some("0123".to_owned()),
            protocol: RequestProtocol::SystemdAbstractAddress,
        };

        // PID 1 systemd manager (UID 0, no service cgroup) -> allowed
        let systemd_mgr = PeerIdentity {
            uid: 0,
            gid: 0,
            pid: Some(1),
            cgroup_unit: None,
        };
        assert_eq!(
            verify_peer_identity(&req, &systemd_mgr, PeerVerificationPolicy::StrictSystemd),
            Ok(())
        );

        // Non-root process inside matching service cgroup -> allowed
        let matching_svc = PeerIdentity {
            uid: 998,
            gid: 998,
            pid: Some(4200),
            cgroup_unit: Some("vaultwarden.service".to_owned()),
        };
        assert_eq!(
            verify_peer_identity(&req, &matching_svc, PeerVerificationPolicy::StrictSystemd),
            Ok(())
        );

        // Root process inside a DIFFERENT service cgroup -> DENIED!
        let compromised_root_svc = PeerIdentity {
            uid: 0,
            gid: 0,
            pid: Some(4300),
            cgroup_unit: Some("evil.service".to_owned()),
        };
        assert!(
            verify_peer_identity(
                &req,
                &compromised_root_svc,
                PeerVerificationPolicy::StrictSystemd
            )
            .is_err()
        );

        // Unprivileged process outside any service cgroup -> DENIED in StrictSystemd!
        let unpriv_outside = PeerIdentity {
            uid: 1000,
            gid: 1000,
            pid: Some(4400),
            cgroup_unit: None,
        };
        assert!(
            verify_peer_identity(&req, &unpriv_outside, PeerVerificationPolicy::StrictSystemd)
                .is_err()
        );

        // Same unprivileged process allowed only when explicitly matched by AllowUid policy
        assert_eq!(
            verify_peer_identity(
                &req,
                &unpriv_outside,
                PeerVerificationPolicy::AllowUid { allowed_uid: 1000 }
            ),
            Ok(())
        );
        // Even with AllowUid, a mismatched service cgroup is STILL denied!
        let unpriv_wrong_svc = PeerIdentity {
            uid: 1000,
            gid: 1000,
            pid: Some(4500),
            cgroup_unit: Some("evil.service".to_owned()),
        };
        assert!(
            verify_peer_identity(
                &req,
                &unpriv_wrong_svc,
                PeerVerificationPolicy::AllowUid { allowed_uid: 1000 }
            )
            .is_err()
        );
    }
}
