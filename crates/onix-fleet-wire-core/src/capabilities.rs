//! `#![no_std]` parse-don't-validate capability newtypes shared across Kiln and fleet repositories.
//!
//! Enforces strict fail-closed construction and deserialization boundaries for:
//! - [`SafeAbsPath`]: canonical absolute POSIX paths rejecting relative paths, `..` (`ParentDir`),
//!   `.` segments, root `/`, backslashes, NUL/control characters, and ASCII/Unicode whitespace or
//!   invisible/format/bidi characters (`\u{00A0}`, `\u{200B}`, `\u{FEFF}`, etc.).
//! - [`Blake3Hex64`]: canonical lowercase 64-hex BLAKE3-256 digests with strict single-prefix
//!   `b3:` wire parsing rejecting uppercase hex and double-prefixed `b3:b3:` tokens.
//! - [`DirectLanIrohUri`]: direct-LAN-only RFC1918 IPv4 Iroh QUIC endpoints
//!   (`iroh://<64-lowercase-hex>@<rfc1918-ipv4>[:<port>]`), rejecting Tailscale CGNAT
//!   (`100.64.0.0/10`), `0.0.0.0`, loopback, public IPs, IPv6, DNS hostnames, relay URLs, and
//!   weak all-zero/all-ff Ed25519 keys.
//! - [`ArgvSafe`]: flag-injection-safe positional/value argv tokens rejecting leading `-`,
//!   NUL/control characters, and ASCII/Unicode whitespace or format characters.
//! - [`PinnedTrustRoot`]: intentionally non-deserializable Ed25519 trust root newtype preventing
//!   self-referential verification against public keys deserialized from untrusted payloads.

use alloc::format;
use alloc::string::String;
use core::fmt;
use core::net::Ipv4Addr;
use core::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::hex::{BLAKE3_HEX_LEN, decode_hex_32_lower, encode_hex_lower, is_canonical_blake3_hex};

/// Maximum UTF-8 byte length admitted for [`SafeAbsPath`].
pub const MAX_SAFE_ABS_PATH_BYTES: usize = 512;
/// Maximum UTF-8 byte length admitted for [`DirectLanIrohUri`].
pub const MAX_DIRECT_LAN_IROH_URI_BYTES: usize = 256;
/// Default UDP port for direct-LAN Iroh QUIC endpoints when omitted from the URI.
pub const DEFAULT_DIRECT_LAN_IROH_PORT: u16 = 7781;
/// Maximum UTF-8 byte length admitted for [`ArgvSafe`].
pub const MAX_ARGV_SAFE_BYTES: usize = 1024;
/// Exact single prefix for wire-formatted BLAKE3 digests (`b3:<64-lowercase-hex>`).
pub const B3_WIRE_PREFIX: &str = "b3:";

/// Returns `true` if `ch` is an invisible Unicode format, zero-width, bidi control,
/// BOM, soft-hyphen, or whitespace character that can smuggle or visually spoof
/// paths, URIs, or CLI tokens.
#[must_use]
pub const fn is_forbidden_whitespace_or_format_char(ch: char) -> bool {
    if ch.is_whitespace() {
        return true;
    }
    matches!(
        ch,
        '\u{00AD}' // SOFT HYPHEN
            | '\u{034F}' // COMBINING GRAPHEME JOINER
            | '\u{061C}' // ARABIC LETTER MARK
            | '\u{115F}'..='\u{1160}' // HANGUL FILLERS
            | '\u{17B4}'..='\u{17B5}' // KHMER VOWEL INHERENT
            | '\u{180E}' // MONGOLIAN VOWEL SEPARATOR
            | '\u{200B}'..='\u{200F}' // ZWSP, ZWNJ, ZWJ, LRM, RLM
            | '\u{202A}'..='\u{202E}' // BIDI EMBEDDING/OVERRIDE
            | '\u{2060}'..='\u{206F}' // WORD JOINER & INVISIBLE FORMAT CHARS
            | '\u{3164}' // HANGUL FILLER
            | '\u{FEFF}' // ZERO WIDTH NO-BREAK SPACE / BOM
            | '\u{FFA0}' // HALFWIDTH HANGUL FILLER
            | '\u{FFF9}'..='\u{FFFB}' // INTERLINEAR ANNOTATION FORMAT
    )
}

/// Returns `true` if `ch` is NUL (`\0`) or any ASCII/Unicode control character (`Cc`).
#[must_use]
pub const fn is_control_or_nul(ch: char) -> bool {
    matches!(ch as u32, 0x00..=0x1F | 0x7F..=0x9F)
}

// ---------------------------------------------------------------------------
// 1. SafeAbsPath
// ---------------------------------------------------------------------------

/// Typed fail-closed validation error for [`SafeAbsPath`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeAbsPathError {
    Empty,
    TooLong { len: usize, max: usize },
    ControlOrNul,
    WhitespaceOrFormatChar,
    Backslash,
    NotAbsolute,
    RootOnly,
    EmptySegment,
    TraversalSegment,
}

impl fmt::Display for SafeAbsPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("safe absolute path must not be empty"),
            Self::TooLong { len, max } => {
                write!(f, "safe absolute path length {len} exceeds maximum {max} bytes")
            }
            Self::ControlOrNul => {
                f.write_str("safe absolute path must not contain NUL or control characters")
            }
            Self::WhitespaceOrFormatChar => f.write_str(
                "safe absolute path must not contain ASCII/Unicode whitespace or invisible format characters",
            ),
            Self::Backslash => f.write_str("safe absolute path must not contain backslashes"),
            Self::NotAbsolute => f.write_str("safe absolute path must start with '/'"),
            Self::RootOnly => f.write_str("safe absolute path must not be filesystem root '/'"),
            Self::EmptySegment => {
                f.write_str("safe absolute path must not contain empty interior segments ('//')")
            }
            Self::TraversalSegment => {
                f.write_str("safe absolute path must not contain '.' or '..' traversal segments")
            }
        }
    }
}

impl core::error::Error for SafeAbsPathError {}

/// Canonical absolute POSIX path validated at construction and deserialization.
///
/// Guarantees:
/// - non-empty and `<= MAX_SAFE_ABS_PATH_BYTES` (512 bytes)
/// - starts with `/` and is not bare `/`
/// - normalized without trailing `/`
/// - zero `//` empty segments, `.` segments, or `..` (`ParentDir`) traversal segments
/// - zero backslashes, NUL bytes, control characters, ASCII/Unicode whitespace, or invisible
///   format/bidi characters (`\u{00A0}`, `\u{200B}`, `\u{FEFF}`, etc.).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SafeAbsPath(String);

impl SafeAbsPath {
    /// Parse and validate a canonical absolute path.
    ///
    /// # Errors
    /// Returns [`SafeAbsPathError`] when any path invariant is violated.
    pub fn parse(raw: &str) -> Result<Self, SafeAbsPathError> {
        if raw.is_empty() {
            return Err(SafeAbsPathError::Empty);
        }
        if raw.len() > MAX_SAFE_ABS_PATH_BYTES {
            return Err(SafeAbsPathError::TooLong {
                len: raw.len(),
                max: MAX_SAFE_ABS_PATH_BYTES,
            });
        }
        if raw.chars().any(is_control_or_nul) {
            return Err(SafeAbsPathError::ControlOrNul);
        }
        if raw.chars().any(is_forbidden_whitespace_or_format_char) {
            return Err(SafeAbsPathError::WhitespaceOrFormatChar);
        }
        if raw.contains('\\') {
            return Err(SafeAbsPathError::Backslash);
        }
        if !raw.starts_with('/') {
            return Err(SafeAbsPathError::NotAbsolute);
        }
        if raw.contains("//") {
            return Err(SafeAbsPathError::EmptySegment);
        }
        let normalized = raw.strip_suffix('/').unwrap_or(raw);
        if normalized.is_empty() {
            return Err(SafeAbsPathError::RootOnly);
        }
        for segment in normalized.split('/').skip(1) {
            if segment.is_empty() {
                return Err(SafeAbsPathError::EmptySegment);
            }
            if segment == "." || segment == ".." {
                return Err(SafeAbsPathError::TraversalSegment);
            }
        }
        Ok(Self(String::from(normalized)))
    }

    /// Borrow the validated canonical absolute path string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume the newtype and return its validated inner `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for SafeAbsPath {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for SafeAbsPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for SafeAbsPath {
    type Err = SafeAbsPathError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<&str> for SafeAbsPath {
    type Error = SafeAbsPathError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl TryFrom<String> for SafeAbsPath {
    type Error = SafeAbsPathError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl Serialize for SafeAbsPath {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SafeAbsPath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// 2. Blake3Hex64
// ---------------------------------------------------------------------------

/// Typed fail-closed validation error for [`Blake3Hex64`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Blake3Hex64Error {
    InvalidLength { found: usize, expected: usize },
    InvalidLowercaseHex,
    MissingB3Prefix,
    DuplicateB3Prefix,
}

impl fmt::Display for Blake3Hex64Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength { found, expected } => write!(
                f,
                "BLAKE3 digest must be exactly {expected} lowercase hex chars (found {found})"
            ),
            Self::InvalidLowercaseHex => {
                f.write_str("BLAKE3 digest must contain only lowercase ASCII hex digits (0-9, a-f)")
            }
            Self::MissingB3Prefix => {
                write!(f, "wire BLAKE3 digest must start with '{B3_WIRE_PREFIX}'")
            }
            Self::DuplicateB3Prefix => write!(
                f,
                "wire BLAKE3 digest must not contain duplicate '{B3_WIRE_PREFIX}{B3_WIRE_PREFIX}' prefix"
            ),
        }
    }
}

impl core::error::Error for Blake3Hex64Error {}

/// Canonical lowercase 64-character hexadecimal BLAKE3-256 digest newtype.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Blake3Hex64(String);

impl Blake3Hex64 {
    /// Parse a bare canonical 64-character lowercase hexadecimal BLAKE3 digest.
    ///
    /// Strictly rejects uppercase hex, wrong lengths, whitespace, and any prefix.
    ///
    /// # Errors
    /// Returns [`Blake3Hex64Error`] on length or lowercase-hex violation.
    pub fn parse(raw: &str) -> Result<Self, Blake3Hex64Error> {
        if raw.len() != BLAKE3_HEX_LEN {
            return Err(Blake3Hex64Error::InvalidLength {
                found: raw.len(),
                expected: BLAKE3_HEX_LEN,
            });
        }
        if !is_canonical_blake3_hex(raw) {
            return Err(Blake3Hex64Error::InvalidLowercaseHex);
        }
        Ok(Self(String::from(raw)))
    }

    /// Parse a wire-formatted `b3:<64-lowercase-hex>` digest with strict single-prefix enforcement.
    ///
    /// Explicitly rejects missing `b3:`, duplicate `b3:b3:`, uppercase hex, and whitespace.
    ///
    /// # Errors
    /// Returns [`Blake3Hex64Error`] on prefix, length, or lowercase-hex violation.
    pub fn parse_prefixed_b3(raw: &str) -> Result<Self, Blake3Hex64Error> {
        let Some(rest) = raw.strip_prefix(B3_WIRE_PREFIX) else {
            return Err(Blake3Hex64Error::MissingB3Prefix);
        };
        if rest.starts_with(B3_WIRE_PREFIX) {
            return Err(Blake3Hex64Error::DuplicateB3Prefix);
        }
        Self::parse(rest)
    }

    /// Construct from 32 raw digest bytes.
    #[must_use]
    pub fn from_bytes(bytes: &[u8; 32]) -> Self {
        Self(encode_hex_lower(bytes))
    }

    /// Compute the canonical [`Blake3Hex64`] digest of `input`.
    #[must_use]
    pub fn hash_bytes(input: &[u8]) -> Self {
        Self::from_bytes(blake3::hash(input).as_bytes())
    }

    /// Decode the canonical digest into its 32 raw bytes.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; 32] {
        decode_hex_32_lower(&self.0).unwrap_or([0u8; 32])
    }

    /// Format with the canonical wire `b3:` prefix.
    #[must_use]
    pub fn to_b3_prefixed(&self) -> String {
        format!("{B3_WIRE_PREFIX}{}", self.0)
    }

    /// Constant-time equality over the 64 lowercase hex bytes.
    #[must_use]
    pub fn ct_eq(&self, other: &Self) -> bool {
        let mut diff = 0u8;
        for (&a, &b) in self.0.as_bytes().iter().zip(other.0.as_bytes().iter()) {
            diff |= a ^ b;
        }
        core::hint::black_box(diff) == 0
    }

    /// Borrow the canonical lowercase 64-hex string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume the newtype and return its validated inner `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for Blake3Hex64 {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Blake3Hex64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Blake3Hex64 {
    type Err = Blake3Hex64Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<&str> for Blake3Hex64 {
    type Error = Blake3Hex64Error;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl TryFrom<String> for Blake3Hex64 {
    type Error = Blake3Hex64Error;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl Serialize for Blake3Hex64 {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Blake3Hex64 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// 3. DirectLanIrohUri
// ---------------------------------------------------------------------------

/// Typed fail-closed validation error for [`DirectLanIrohUri`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectLanIrohUriError {
    EmptyOrTooLong { len: usize, max: usize },
    ControlOrWhitespace,
    LeadingDash,
    InvalidScheme,
    DisallowedUriComponent,
    MissingAuthoritySeparator,
    DuplicateAtSign,
    InvalidEndpointId,
    WeakEndpointId,
    Ipv6Disallowed,
    InvalidPort,
    NonIpv4Host,
    UnspecifiedAddress,
    TailscaleCgnatDisallowed { ip: String },
    NonRfc1918Address { ip: String },
}

impl fmt::Display for DirectLanIrohUriError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyOrTooLong { len, max } => {
                write!(f, "direct-LAN Iroh URI length {len} must be in 1..={max}")
            }
            Self::ControlOrWhitespace => f.write_str(
                "direct-LAN Iroh URI must not contain control, whitespace, or Unicode format chars",
            ),
            Self::LeadingDash => f.write_str("direct-LAN Iroh URI must not start with '-'"),
            Self::InvalidScheme => {
                f.write_str("direct-LAN Iroh URI must use 'iroh://' scheme (direct-LAN QUIC only)")
            }
            Self::DisallowedUriComponent => {
                f.write_str("direct-LAN Iroh URI must not contain path, query, or fragment")
            }
            Self::MissingAuthoritySeparator => {
                f.write_str("direct-LAN Iroh URI must contain '@<rfc1918-ipv4>[:<port>]'")
            }
            Self::DuplicateAtSign => f.write_str("direct-LAN Iroh URI must contain exactly one '@'"),
            Self::InvalidEndpointId => {
                f.write_str("direct-LAN Iroh URI endpoint id must be 64 lowercase hex chars")
            }
            Self::WeakEndpointId => {
                f.write_str("direct-LAN Iroh URI rejected weak all-zero or all-ff endpoint id")
            }
            Self::Ipv6Disallowed => {
                f.write_str("IPv6 literals are disallowed; RFC1918 direct-LAN IPv4 required")
            }
            Self::InvalidPort => {
                f.write_str("direct-LAN Iroh URI port must be a canonical integer in 1..=65535")
            }
            Self::NonIpv4Host => f.write_str(
                "direct-LAN Iroh URI host must be a literal RFC1918 IPv4 address (no hostnames or relay URLs)",
            ),
            Self::UnspecifiedAddress => {
                f.write_str("direct-LAN Iroh URI must not use unspecified address 0.0.0.0")
            }
            Self::TailscaleCgnatDisallowed { ip } => write!(
                f,
                "direct-LAN Iroh URI rejected Tailscale CGNAT address '{ip}' (100.64.0.0/10 forbidden)"
            ),
            Self::NonRfc1918Address { ip } => write!(
                f,
                "direct-LAN Iroh URI rejected non-RFC1918 address '{ip}' (10/8, 172.16/12, 192.168/16 required)"
            ),
        }
    }
}

impl core::error::Error for DirectLanIrohUriError {}

/// Validated direct-LAN RFC1918 Iroh QUIC endpoint URI
/// (`iroh://<64-lowercase-hex>@<rfc1918-ipv4>:<port>`).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DirectLanIrohUri {
    endpoint_id: Blake3Hex64,
    ipv4: Ipv4Addr,
    port: u16,
    canonical: String,
}

impl DirectLanIrohUri {
    /// Parse and strictly validate a direct-LAN Iroh QUIC endpoint URI.
    ///
    /// # Errors
    /// Returns [`DirectLanIrohUriError`] on scheme, relay/hostname, non-RFC1918 IP, Tailscale
    /// CGNAT, unspecified `0.0.0.0`, IPv6, weak key, port, or control/whitespace violation.
    pub fn parse(raw: &str) -> Result<Self, DirectLanIrohUriError> {
        if raw.is_empty() || raw.len() > MAX_DIRECT_LAN_IROH_URI_BYTES {
            return Err(DirectLanIrohUriError::EmptyOrTooLong {
                len: raw.len(),
                max: MAX_DIRECT_LAN_IROH_URI_BYTES,
            });
        }
        if raw.starts_with('-') {
            return Err(DirectLanIrohUriError::LeadingDash);
        }
        if raw
            .chars()
            .any(|ch| is_control_or_nul(ch) || is_forbidden_whitespace_or_format_char(ch))
        {
            return Err(DirectLanIrohUriError::ControlOrWhitespace);
        }
        let Some(authority) = raw.strip_prefix("iroh://") else {
            return Err(DirectLanIrohUriError::InvalidScheme);
        };
        if authority.contains('/') || authority.contains('?') || authority.contains('#') {
            return Err(DirectLanIrohUriError::DisallowedUriComponent);
        }
        let Some((eid_raw, host_port)) = authority.split_once('@') else {
            return Err(DirectLanIrohUriError::MissingAuthoritySeparator);
        };
        if host_port.is_empty() || host_port.contains('@') {
            return Err(DirectLanIrohUriError::DuplicateAtSign);
        }
        let endpoint_id =
            Blake3Hex64::parse(eid_raw).map_err(|_| DirectLanIrohUriError::InvalidEndpointId)?;
        let raw_bytes = endpoint_id.to_bytes();
        if raw_bytes.iter().all(|&b| b == 0x00) || raw_bytes.iter().all(|&b| b == 0xff) {
            return Err(DirectLanIrohUriError::WeakEndpointId);
        }
        if host_port.contains('[') || host_port.contains(']') {
            return Err(DirectLanIrohUriError::Ipv6Disallowed);
        }
        let (host_str, port) = match host_port.split_once(':') {
            Some((host, port_str)) => {
                if port_str.is_empty()
                    || !port_str.bytes().all(|b| b.is_ascii_digit())
                    || port_str.starts_with('0')
                {
                    return Err(DirectLanIrohUriError::InvalidPort);
                }
                let parsed_port = port_str
                    .parse::<u16>()
                    .map_err(|_| DirectLanIrohUriError::InvalidPort)?;
                (host, parsed_port)
            }
            None => (host_port, DEFAULT_DIRECT_LAN_IROH_PORT),
        };
        let ipv4 = host_str
            .parse::<Ipv4Addr>()
            .map_err(|_| DirectLanIrohUriError::NonIpv4Host)?;
        validate_rfc1918_direct_lan_ipv4(ipv4)?;
        let canonical = format!("iroh://{endpoint_id}@{ipv4}:{port}");
        Ok(Self {
            endpoint_id,
            ipv4,
            port,
            canonical,
        })
    }

    /// Validated 64-lowercase-hex Iroh Ed25519 endpoint identifier.
    #[must_use]
    pub const fn endpoint_id(&self) -> &Blake3Hex64 {
        &self.endpoint_id
    }

    /// Validated RFC1918 direct-LAN IPv4 address.
    #[must_use]
    pub const fn ipv4(&self) -> Ipv4Addr {
        self.ipv4
    }

    /// Validated non-zero UDP port.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// Canonical `iroh://<64-lowercase-hex>@<rfc1918-ipv4>:<port>` URI string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.canonical
    }

    /// Consume the newtype and return its canonical URI string.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.canonical
    }
}

fn validate_rfc1918_direct_lan_ipv4(ipv4: Ipv4Addr) -> Result<(), DirectLanIrohUriError> {
    if ipv4.is_unspecified() {
        return Err(DirectLanIrohUriError::UnspecifiedAddress);
    }
    let octets = ipv4.octets();
    // Tailscale CGNAT range: 100.64.0.0/10 (100.64.0.0 ..= 100.127.255.255)
    if octets[0] == 100 && (octets[1] & 0b1100_0000) == 64 {
        return Err(DirectLanIrohUriError::TailscaleCgnatDisallowed {
            ip: format!("{ipv4}"),
        });
    }
    let is_rfc1918 = octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168);
    if !is_rfc1918 {
        return Err(DirectLanIrohUriError::NonRfc1918Address {
            ip: format!("{ipv4}"),
        });
    }
    Ok(())
}

impl AsRef<str> for DirectLanIrohUri {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for DirectLanIrohUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical)
    }
}

impl FromStr for DirectLanIrohUri {
    type Err = DirectLanIrohUriError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<&str> for DirectLanIrohUri {
    type Error = DirectLanIrohUriError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl TryFrom<String> for DirectLanIrohUri {
    type Error = DirectLanIrohUriError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl Serialize for DirectLanIrohUri {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.canonical)
    }
}

impl<'de> Deserialize<'de> for DirectLanIrohUri {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// 4. ArgvSafe
// ---------------------------------------------------------------------------

/// Typed fail-closed validation error for [`ArgvSafe`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgvSafeError {
    Empty,
    TooLong { len: usize, max: usize },
    LeadingDashFlagSmuggling,
    ControlOrNul,
    WhitespaceOrFormatChar,
}

impl fmt::Display for ArgvSafeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("argv token must not be empty"),
            Self::TooLong { len, max } => {
                write!(f, "argv token length {len} exceeds maximum {max} bytes")
            }
            Self::LeadingDashFlagSmuggling => {
                f.write_str("positional argv token must not start with '-' (flag smuggling denied)")
            }
            Self::ControlOrNul => {
                f.write_str("argv token must not contain NUL or control characters")
            }
            Self::WhitespaceOrFormatChar => f.write_str(
                "argv token must not contain ASCII/Unicode whitespace or invisible format characters",
            ),
        }
    }
}

impl core::error::Error for ArgvSafeError {}

/// Positional/value command argument validated against flag smuggling (`-...`),
/// NUL/control characters, and ASCII/Unicode whitespace or invisible format characters.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ArgvSafe(String);

impl ArgvSafe {
    /// Parse and validate a single flag-injection-safe argv token.
    ///
    /// # Errors
    /// Returns [`ArgvSafeError`] if the token is empty, oversized, begins with `-`,
    /// or contains NUL, control, whitespace, or Unicode format characters.
    pub fn parse(raw: &str) -> Result<Self, ArgvSafeError> {
        if raw.is_empty() {
            return Err(ArgvSafeError::Empty);
        }
        if raw.len() > MAX_ARGV_SAFE_BYTES {
            return Err(ArgvSafeError::TooLong {
                len: raw.len(),
                max: MAX_ARGV_SAFE_BYTES,
            });
        }
        if raw.starts_with('-') {
            return Err(ArgvSafeError::LeadingDashFlagSmuggling);
        }
        if raw.chars().any(is_control_or_nul) {
            return Err(ArgvSafeError::ControlOrNul);
        }
        if raw.chars().any(is_forbidden_whitespace_or_format_char) {
            return Err(ArgvSafeError::WhitespaceOrFormatChar);
        }
        Ok(Self(String::from(raw)))
    }

    /// Promote a validated [`SafeAbsPath`] into an [`ArgvSafe`] token (guaranteed leading `/`).
    #[must_use]
    pub fn from_safe_abs_path(path: &SafeAbsPath) -> Self {
        Self(String::from(path.as_str()))
    }

    /// Promote a validated [`Blake3Hex64`] digest into an [`ArgvSafe`] token.
    #[must_use]
    pub fn from_blake3(digest: &Blake3Hex64) -> Self {
        Self(String::from(digest.as_str()))
    }

    /// Promote a validated [`DirectLanIrohUri`] into an [`ArgvSafe`] token.
    #[must_use]
    pub fn from_direct_lan_uri(uri: &DirectLanIrohUri) -> Self {
        Self(String::from(uri.as_str()))
    }

    /// Borrow the validated argv token string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume the newtype and return its validated inner `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for ArgvSafe {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for ArgvSafe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ArgvSafe {
    type Err = ArgvSafeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<&str> for ArgvSafe {
    type Error = ArgvSafeError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl TryFrom<String> for ArgvSafe {
    type Error = ArgvSafeError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl Serialize for ArgvSafe {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ArgvSafe {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// 5. PinnedTrustRoot (non-deserializable anti-theater trust anchor)
// ---------------------------------------------------------------------------

/// Out-of-band pinned Ed25519 trust root public key.
///
/// Intentionally does **not** implement `serde::Deserialize` so it can never be
/// deserialized from an untrusted payload struct alongside the signature it verifies
/// (Octet Anti-Theater Ban 2).
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct PinnedTrustRoot([u8; 32]);

impl PinnedTrustRoot {
    /// Construct a pinned trust root from trusted out-of-band 32-byte key material.
    ///
    /// Rejects weak all-zero and all-ff keys fail-closed.
    ///
    /// # Errors
    /// Returns [`Blake3Hex64Error::InvalidLowercaseHex`] if the key is weak all-zero/all-ff.
    pub fn from_trusted_bytes(bytes: [u8; 32]) -> Result<Self, Blake3Hex64Error> {
        if bytes.iter().all(|&b| b == 0x00) || bytes.iter().all(|&b| b == 0xff) {
            return Err(Blake3Hex64Error::InvalidLowercaseHex);
        }
        Ok(Self(bytes))
    }

    /// Construct a pinned trust root from a trusted out-of-band canonical 64-hex string.
    ///
    /// # Errors
    /// Returns [`Blake3Hex64Error`] if the hex string is non-canonical or weak.
    pub fn from_trusted_hex(hex: &str) -> Result<Self, Blake3Hex64Error> {
        let parsed = Blake3Hex64::parse(hex)?;
        Self::from_trusted_bytes(parsed.to_bytes())
    }

    /// Borrow the pinned 32-byte Ed25519 public key.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Format the pinned public key as canonical lowercase 64-hex.
    #[must_use]
    pub fn to_hex(&self) -> String {
        encode_hex_lower(&self.0)
    }
}

impl fmt::Debug for PinnedTrustRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PinnedTrustRoot({})", self.to_hex())
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::string::ToString;

    use super::*;

    const VALID_HEX: &str =
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn safe_abs_path_accepts_canonical_and_normalizes_trailing_slash()
    -> Result<(), SafeAbsPathError> {
        let p1 = SafeAbsPath::parse("/var/lib/kiln/replays/attempt-1.json")?;
        assert_eq!(p1.as_str(), "/var/lib/kiln/replays/attempt-1.json");
        let p2 = SafeAbsPath::parse("/var/lib/mantle/")?;
        assert_eq!(p2.as_str(), "/var/lib/mantle");
        assert_eq!(p2.to_string(), "/var/lib/mantle");
        Ok(())
    }

    #[test]
    fn safe_abs_path_rejects_adversarial_traversal_nul_controls_and_unicode_ws() {
        let cases: &[(&str, SafeAbsPathError)] = &[
            ("", SafeAbsPathError::Empty),
            ("relative/path", SafeAbsPathError::NotAbsolute),
            ("./relative", SafeAbsPathError::NotAbsolute),
            ("/", SafeAbsPathError::RootOnly),
            ("///", SafeAbsPathError::EmptySegment),
            ("/var//lib/kiln", SafeAbsPathError::EmptySegment),
            ("/etc/../etc/shadow", SafeAbsPathError::TraversalSegment),
            ("/var/lib/./kiln", SafeAbsPathError::TraversalSegment),
            ("/var/lib/..", SafeAbsPathError::TraversalSegment),
            ("/var/lib\\escape", SafeAbsPathError::Backslash),
            ("/var/lib/nul\0byte", SafeAbsPathError::ControlOrNul),
            ("/var/lib/newline\nBAD=1", SafeAbsPathError::ControlOrNul),
            ("/var/lib/del\x7f", SafeAbsPathError::ControlOrNul),
            ("/var/lib/space path", SafeAbsPathError::WhitespaceOrFormatChar),
            (
                "/var/lib/nbsp\u{00A0}path",
                SafeAbsPathError::WhitespaceOrFormatChar,
            ),
            (
                "/var/lib/zwsp\u{200B}path",
                SafeAbsPathError::WhitespaceOrFormatChar,
            ),
            (
                "/var/lib/bom\u{FEFF}path",
                SafeAbsPathError::WhitespaceOrFormatChar,
            ),
            (
                "/var/lib/bidi\u{202E}path",
                SafeAbsPathError::WhitespaceOrFormatChar,
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(
                SafeAbsPath::parse(input),
                Err(expected.clone()),
                "expected {expected:?} for {input:?}"
            );
        }
        let oversized = format!("/{}", "a".repeat(MAX_SAFE_ABS_PATH_BYTES));
        assert!(matches!(
            SafeAbsPath::parse(&oversized),
            Err(SafeAbsPathError::TooLong { .. })
        ));
        assert!(serde_json::from_str::<SafeAbsPath>("\"/etc/../etc/shadow\"").is_err());
    }

    #[test]
    fn blake3_hex64_accepts_canonical_and_rejects_uppercase_and_double_b3_prefix()
    -> Result<(), Blake3Hex64Error> {
        let d = Blake3Hex64::parse(VALID_HEX)?;
        assert_eq!(d.as_str(), VALID_HEX);
        assert!(d.ct_eq(&Blake3Hex64::from_bytes(&d.to_bytes())));

        let prefixed = format!("b3:{VALID_HEX}");
        let parsed_prefixed = Blake3Hex64::parse_prefixed_b3(&prefixed)?;
        assert_eq!(parsed_prefixed, d);
        assert_eq!(parsed_prefixed.to_b3_prefixed(), prefixed);

        // Adversarial rejections:
        assert_eq!(
            Blake3Hex64::parse(&VALID_HEX.to_ascii_uppercase()),
            Err(Blake3Hex64Error::InvalidLowercaseHex)
        );
        assert_eq!(
            Blake3Hex64::parse(&prefixed),
            Err(Blake3Hex64Error::InvalidLength {
                found: 67,
                expected: 64
            })
        );
        assert_eq!(
            Blake3Hex64::parse_prefixed_b3(&format!("b3:b3:{VALID_HEX}")),
            Err(Blake3Hex64Error::DuplicateB3Prefix)
        );
        assert_eq!(
            Blake3Hex64::parse_prefixed_b3(VALID_HEX),
            Err(Blake3Hex64Error::MissingB3Prefix)
        );
        assert_eq!(
            Blake3Hex64::parse_prefixed_b3(&format!("b3:{}", VALID_HEX.to_ascii_uppercase())),
            Err(Blake3Hex64Error::InvalidLowercaseHex)
        );
        assert!(serde_json::from_str::<Blake3Hex64>(&format!("\"{}\"", VALID_HEX.to_ascii_uppercase())).is_err());
        Ok(())
    }

    #[test]
    fn direct_lan_iroh_uri_accepts_rfc1918_and_rejects_relays_cgnat_and_weak_keys()
    -> Result<(), DirectLanIrohUriError> {
        let uri_default = DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@10.0.4.21"))?;
        assert_eq!(uri_default.port(), DEFAULT_DIRECT_LAN_IROH_PORT);
        assert_eq!(uri_default.ipv4(), Ipv4Addr::new(10, 0, 4, 21));
        assert_eq!(
            uri_default.as_str(),
            format!("iroh://{VALID_HEX}@10.0.4.21:{DEFAULT_DIRECT_LAN_IROH_PORT}")
        );

        let uri_172 = DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@172.16.8.9:8443"))?;
        assert_eq!(uri_172.port(), 8443);

        let uri_192 = DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@192.168.1.50:7781"))?;
        assert_eq!(uri_192.ipv4(), Ipv4Addr::new(192, 168, 1, 50));

        // Adversarial rejections:
        assert!(matches!(
            DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@100.64.12.34:7781")),
            Err(DirectLanIrohUriError::TailscaleCgnatDisallowed { .. })
        ));
        assert_eq!(
            DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@0.0.0.0:7781")),
            Err(DirectLanIrohUriError::UnspecifiedAddress)
        );
        for non_rfc1918 in ["127.0.0.1", "8.8.8.8", "169.254.1.1", "172.32.0.1"] {
            assert!(
                matches!(
                    DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@{non_rfc1918}:7781")),
                    Err(DirectLanIrohUriError::NonRfc1918Address { .. })
                ),
                "expected NonRfc1918Address for {non_rfc1918}"
            );
        }
        assert_eq!(
            DirectLanIrohUri::parse("https://relay.iroh.network/node"),
            Err(DirectLanIrohUriError::InvalidScheme)
        );
        assert_eq!(
            DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@relay.iroh.network:7781")),
            Err(DirectLanIrohUriError::NonIpv4Host)
        );
        assert_eq!(
            DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@[::1]:7781")),
            Err(DirectLanIrohUriError::Ipv6Disallowed)
        );
        assert_eq!(
            DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@10.0.0.1:0")),
            Err(DirectLanIrohUriError::InvalidPort)
        );
        assert_eq!(
            DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@10.0.0.1:7781/relay")),
            Err(DirectLanIrohUriError::DisallowedUriComponent)
        );
        assert_eq!(
            DirectLanIrohUri::parse(&format!("iroh://{}@10.0.0.1:7781", "0".repeat(64))),
            Err(DirectLanIrohUriError::WeakEndpointId)
        );
        assert_eq!(
            DirectLanIrohUri::parse(&format!("iroh://{}@10.0.0.1:7781", "f".repeat(64))),
            Err(DirectLanIrohUriError::WeakEndpointId)
        );
        assert_eq!(
            DirectLanIrohUri::parse(&format!("-iroh://{VALID_HEX}@10.0.0.1:7781")),
            Err(DirectLanIrohUriError::LeadingDash)
        );
        assert_eq!(
            DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@10.0.0.1:7781\u{200B}")),
            Err(DirectLanIrohUriError::ControlOrWhitespace)
        );
        assert_eq!(
            DirectLanIrohUri::parse(&format!("iroh://{VALID_HEX}@10.0.0.1:7781\u{00A0}")),
            Err(DirectLanIrohUriError::ControlOrWhitespace)
        );
        Ok(())
    }

    #[test]
    fn argv_safe_accepts_positional_values_and_rejects_flag_smuggling_and_unicode_ws()
    -> Result<(), ArgvSafeError> {
        let ok = ArgvSafe::parse("//crates/kiln-fleet:test")?;
        assert_eq!(ok.as_str(), "//crates/kiln-fleet:test");

        let from_path = ArgvSafe::from_safe_abs_path(
            &SafeAbsPath::parse("/var/lib/kiln/replays/out.json")
                .map_err(|_| ArgvSafeError::Empty)?,
        );
        assert_eq!(from_path.as_str(), "/var/lib/kiln/replays/out.json");

        for (bad, expected) in [
            ("", ArgvSafeError::Empty),
            ("-", ArgvSafeError::LeadingDashFlagSmuggling),
            ("-f", ArgvSafeError::LeadingDashFlagSmuggling),
            ("--exec=evil", ArgvSafeError::LeadingDashFlagSmuggling),
            ("arg\0smuggle", ArgvSafeError::ControlOrNul),
            ("arg\nsmuggle", ArgvSafeError::ControlOrNul),
            ("arg with space", ArgvSafeError::WhitespaceOrFormatChar),
            ("arg\u{00A0}nbsp", ArgvSafeError::WhitespaceOrFormatChar),
            ("arg\u{200B}zwsp", ArgvSafeError::WhitespaceOrFormatChar),
            ("arg\u{FEFF}bom", ArgvSafeError::WhitespaceOrFormatChar),
        ] {
            assert_eq!(
                ArgvSafe::parse(bad),
                Err(expected.clone()),
                "expected {expected:?} for {bad:?}"
            );
        }
        let oversized = "a".repeat(MAX_ARGV_SAFE_BYTES + 1);
        assert!(matches!(
            ArgvSafe::parse(&oversized),
            Err(ArgvSafeError::TooLong { .. })
        ));
        assert!(serde_json::from_str::<ArgvSafe>("\"--exec=evil\"").is_err());
        Ok(())
    }

    #[test]
    fn pinned_trust_root_accepts_valid_hex_and_rejects_weak_keys()
    -> Result<(), Blake3Hex64Error> {
        let root = PinnedTrustRoot::from_trusted_hex(VALID_HEX)?;
        assert_eq!(root.to_hex(), VALID_HEX);
        assert!(PinnedTrustRoot::from_trusted_bytes([0u8; 32]).is_err());
        assert!(PinnedTrustRoot::from_trusted_bytes([0xffu8; 32]).is_err());
        assert!(PinnedTrustRoot::from_trusted_hex(&VALID_HEX.to_ascii_uppercase()).is_err());
        Ok(())
    }
}
