//! Immutable Cargo and Nix source-selection agreement.
//!
//! Source revisions carry an explicit Git object format so SHA-1 and SHA-256
//! repositories stay unambiguous. Git object IDs remain external protocol
//! identities and are never substituted for Onix-owned BLAKE3 identities.

// r[impl onix.differential_harness.source_revision]
// r[impl onix.differential_harness.git_object_identity.tagged]
// r[impl onix.differential_harness.git_object_identity.selection]
// r[impl onix.differential_harness.git_object_identity.compatibility]
// r[impl onix.differential_harness.git_object_identity.digest_boundary]

/// Supported Git object formats.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitObjectFormat {
    /// Git SHA-1 object format.
    Sha1,
    /// Git SHA-256 object format.
    Sha256,
}

impl GitObjectFormat {
    /// Returns the canonical format label.
    #[allow(
        unknown_lints,
        fragile_exhaustive_enum_match,
        reason = "the closed Git object format maps every admitted variant to one label"
    )]
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sha1 => SHA1_LABEL,
            Self::Sha256 => SHA256_LABEL,
        }
    }

    /// Returns the full lowercase-hex character count for this format.
    #[allow(
        unknown_lints,
        fragile_exhaustive_enum_match,
        usize_in_public_api,
        reason = "character counts are small fixed constants for two closed formats"
    )]
    #[must_use]
    pub const fn hex_character_count(self) -> usize {
        match self {
            Self::Sha1 => SHA1_HEX_CHARACTERS,
            Self::Sha256 => SHA256_HEX_CHARACTERS,
        }
    }
}

/// One canonical tagged Git object ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GitObjectId {
    /// Exact object format tag.
    pub format: GitObjectFormat,
    /// Canonical lowercase-hexadecimal object bytes.
    bytes: [u8; MAXIMUM_OBJECT_BYTES],
    /// Number of canonical bytes stored.
    byte_count: usize,
}

impl GitObjectId {
    /// Returns the object format.
    #[must_use]
    pub const fn format(self) -> GitObjectFormat {
        self.format
    }

    /// Returns the canonical lowercase-hexadecimal text.
    #[must_use]
    pub fn to_hex(self) -> alloc::string::String {
        let mut output = alloc::string::String::with_capacity(self.format.hex_character_count());
        for index in 0..self.byte_count {
            let byte = self.bytes[index];
            output.push(char::from(
                HEX_CHARACTERS[usize::from(byte >> HEX_NIBBLE_BITS)],
            ));
            output.push(char::from(
                HEX_CHARACTERS[usize::from(byte & HEX_LOW_NIBBLE_MASK)],
            ));
        }
        debug_assert_eq!(output.len(), self.format.hex_character_count());
        output
    }

    /// Returns the canonical object bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.byte_count]
    }
}

/// Git object identity admission failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitObjectIdError {
    /// The format tag is not an admitted Git object format.
    UnknownFormat,
    /// The value has the wrong character count for the format.
    InvalidLength,
    /// The value contains non-lowercase or non-hexadecimal text.
    NotLowercaseHex,
    /// The value is the all-zero null object ID.
    NullObjectId,
}

/// Admits one tagged canonical Git object ID without any repository access.
pub fn admit_git_object_id(
    format: GitObjectFormat,
    value: &str,
) -> Result<GitObjectId, GitObjectIdError> {
    if value.len() != format.hex_character_count() {
        return Err(GitObjectIdError::InvalidLength);
    }
    let mut bytes = [0_u8; MAXIMUM_OBJECT_BYTES];
    let mut byte_count = 0_usize;
    let mut has_nonzero_byte = false;
    for pair in value.as_bytes().chunks(HEX_CHARACTERS_PER_BYTE) {
        let high = decode_nibble(pair[0])?;
        let low = decode_nibble(pair[1])?;
        let byte = (high << HEX_NIBBLE_BITS) | low;
        if byte != 0 {
            has_nonzero_byte = true;
        }
        bytes[byte_count] = byte;
        byte_count += 1;
    }
    if !has_nonzero_byte {
        return Err(GitObjectIdError::NullObjectId);
    }
    let admitted = GitObjectId {
        format,
        bytes,
        byte_count,
    };
    debug_assert_eq!(
        admitted.byte_count,
        format.hex_character_count() / HEX_CHARACTERS_PER_BYTE
    );
    debug_assert_eq!(admitted.to_hex(), value);
    Ok(admitted)
}

/// Admits one legacy full SHA-1 revision through the explicit compatibility
/// adapter. A non-full canonical SHA-1 value is rejected without guessing.
// r[impl onix.differential_harness.git_object_identity.compatibility]
pub fn admit_legacy_sha1_revision(value: &str) -> Result<GitObjectId, GitObjectIdError> {
    admit_git_object_id(GitObjectFormat::Sha1, value)
}

/// Requires equal Git object formats and equal canonical bytes.
// r[impl onix.differential_harness.git_object_identity.selection]
pub fn source_selection_by_git_object_ids(
    selected: SourceSelection<'_>,
    cargo: GitObjectId,
    nix: GitObjectId,
) -> Result<(), SourceSelectionError> {
    if cargo.format != nix.format {
        return Err(SourceSelectionError::FormatMismatch);
    }
    if cargo != nix {
        return Err(SourceSelectionError::RevisionMismatch);
    }
    debug_assert_eq!(selected.cargo_revision, selected.nix_revision);
    debug_assert_eq!(cargo.to_hex(), selected.cargo_revision);
    debug_assert_eq!(nix.to_hex(), selected.nix_revision);
    Ok(())
}

/// Returns whether one acquisition adapter supports the selected format.
#[must_use]
pub fn git_format_supported(capabilities: &[GitObjectFormat], format: GitObjectFormat) -> bool {
    capabilities.contains(&format)
}

/// Domain-separated source binding: an external Git object ID and an
/// Onix-owned BLAKE3 identity kept in their own roles.
// r[impl onix.differential_harness.git_object_identity.digest_boundary]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceBinding {
    /// Exact external Git object identity.
    pub git: GitObjectId,
    /// Exact Onix-owned BLAKE3 content identity.
    pub blake3: super::Identity,
}

/// Classifies one Git object format label.
pub fn classify_format(label: &str) -> Result<GitObjectFormat, GitObjectIdError> {
    match label {
        SHA1_LABEL => Ok(GitObjectFormat::Sha1),
        SHA256_LABEL => Ok(GitObjectFormat::Sha256),
        _ => Err(GitObjectIdError::UnknownFormat),
    }
}

/// Preserves full lowercase-hexadecimal Cargo and Nix source revisions.
///
/// This entry point keeps its SHA-1 meaning through the explicit
/// compatibility adapter and rejects non-full values without guessing.
pub fn validate_source_selection(
    selection: SourceSelection<'_>,
) -> Result<(), SourceSelectionError> {
    let cargo = admit_legacy_sha1_revision(selection.cargo_revision)
        .map_err(|_| SourceSelectionError::InvalidCargoRevision)?;
    let nix = admit_legacy_sha1_revision(selection.nix_revision)
        .map_err(|_| SourceSelectionError::InvalidNixRevision)?;
    source_selection_by_git_object_ids(selection, cargo, nix)
}

/// Cargo and Nix source revisions selected by one consumer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceSelection<'revision> {
    /// Full revision selected by Cargo.
    pub cargo_revision: &'revision str,
    /// Full revision selected by Nix.
    pub nix_revision: &'revision str,
}

/// Source-selection validation failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceSelectionError {
    /// Cargo revision is not one full canonical SHA-1 object ID.
    InvalidCargoRevision,
    /// Nix revision is not one full canonical SHA-1 object ID.
    InvalidNixRevision,
    /// Cargo and Nix select different revisions.
    RevisionMismatch,
    /// The selected object formats differ.
    FormatMismatch,
}

const SHA1_LABEL: &str = "sha1";
const SHA256_LABEL: &str = "sha256";
const SHA1_HEX_CHARACTERS: usize = 40;
const SHA256_HEX_CHARACTERS: usize = 64;
const MAXIMUM_OBJECT_BYTES: usize = 32;
const HEX_NIBBLE_BITS: u32 = 4;
const HEX_ALPHA_OFFSET: u8 = 10;
const HEX_CHARACTERS_PER_BYTE: usize = 2;
const HEX_LOW_NIBBLE_MASK: u8 = 0x0f;

const fn decode_nibble(value: u8) -> Result<u8, GitObjectIdError> {
    match value {
        b'0'..=b'9' => match value.checked_sub(b'0') {
            Some(digit) => Ok(digit),
            None => Err(GitObjectIdError::NotLowercaseHex),
        },
        b'a'..=b'f' => match value.checked_sub(b'a') {
            Some(offset) => match offset.checked_add(HEX_ALPHA_OFFSET) {
                Some(digit) => Ok(digit),
                None => Err(GitObjectIdError::NotLowercaseHex),
            },
            None => Err(GitObjectIdError::NotLowercaseHex),
        },
        _ => Err(GitObjectIdError::NotLowercaseHex),
    }
}

const HEX_CHARACTERS: [u8; 16] = *b"0123456789abcdef";
