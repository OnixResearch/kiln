//! Pure, `#![no_std]` + `alloc`, zero-async, `#![forbid(unsafe_code)]` wire contract primitives shared
//! across OnixOS and Kiln Iroh fleet services.
//!
//! This crate intentionally carries zero async runtime, zero OS/Unix dependencies,
//! and zero ambient clock reads so that every validator, parser, and canonicalizer
//! is 100% deterministic and fail-closed.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod canonical_json;
pub mod capabilities;
pub mod disk_headroom;
pub mod fleet_manifest;
pub mod hex;
pub mod store_path;

pub use canonical_json::{
    CanonicalJsonError, MAX_CANONICAL_JSON_DEPTH, canonical_python_json_string,
    compute_canonical_receipt_blake3, try_canonical_python_json_string,
};
pub use capabilities::{
    ArgvSafe, ArgvSafeError, B3_WIRE_PREFIX, Blake3Hex64, Blake3Hex64Error,
    DEFAULT_DIRECT_LAN_IROH_PORT, DirectLanIrohUri, DirectLanIrohUriError, MAX_ARGV_SAFE_BYTES,
    MAX_DIRECT_LAN_IROH_URI_BYTES, MAX_SAFE_ABS_PATH_BYTES, PinnedTrustRoot, SafeAbsPath,
    SafeAbsPathError, is_control_or_nul, is_forbidden_whitespace_or_format_char,
};
pub use disk_headroom::{
    DEFAULT_MIN_FREE_BYTES, DISK_CRITICAL_USED_PCT, DISK_WARN_USED_PCT, DiskHealthReport,
    DiskHealthStatus, evaluate_disk_health,
};
pub use fleet_manifest::{
    DEFAULT_IROH_FLEET_MANIFEST_PATH, FleetEndpointSelector, FleetManifestError, FleetPeerRecord,
    IROH_FLEET_MANIFEST_SCHEMA, IrohAlpnEntry, IrohFleetCapabilities, IrohFleetConfig,
    MAX_FLEET_ALPNS, MAX_FLEET_MANIFEST_BYTES, MAX_FLEET_PEERS, MAX_HOST_NAME_BYTES,
    MAX_PEER_ENDPOINTS, MAX_TRUSTED_AUTHORITY_KEYS, parse_ed25519_public_key_hex,
    parse_fleet_manifest_json,
};
pub use hex::{
    BLAKE3_HEX_LEN, blake3_hash_hex, decode_hex_32_lower, decode_hex_64_lower, encode_hex_lower,
    hex_nibble_lower, is_canonical_blake3_hex,
};
pub use store_path::{
    MANTLE_STORE_PREFIX, MANTLE_STORE_ROOT, MAX_STORE_PATH_BYTES, NIX_STORE_HASH_LEN,
    NIX_STORE_PREFIX, NIX_STORE_ROOT, StorePathError, is_canonical_store_path_or_subpath,
    is_canonical_store_root_or_subpath, strip_canonical_store_prefix, validate_nix_store_path,
};
