// r[verify kiln.web.developer_loop.cache]

use std::os::unix::fs::PermissionsExt as _;

use base64::Engine as _;

mod eviction;
mod faults;
mod integrity;

pub(super) fn key() -> super::CacheKey {
    super::CacheKey {
        project_id: "project".into(),
        node_id: "build".into(),
        producer: "builder-v1".into(),
        toolchain: "rustc-reviewed-v1".into(),
        platform: "linux-x86_64".into(),
        inputs: std::collections::BTreeMap::from([(
            std::path::PathBuf::from("Cargo.lock"),
            blake3::hash(b"lock-v1").to_hex().to_string(),
        )]),
        paths: vec!["target/cache".into()],
    }
}

pub(super) fn envelope(bytes: &[u8]) -> super::CacheEnvelope {
    super::CacheEnvelope::new(super::CacheEntry {
        key: key(),
        files: vec![super::CacheFile {
            path: "target/cache/object".into(),
            blake3: crate::reports::Blake3Hex::of_bytes(bytes),
            body_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        }],
    })
    .unwrap_or_else(|error| unreachable!("{}: {:?}", "cache fixture operation succeeds", error))
}

pub(super) fn profile(path: &std::path::Path) -> super::CacheProfile {
    super::CacheProfile {
        schema: "kiln.web-cache.v1".into(),
        directory: path.into(),
        maximum_entry_bytes: 4096,
        maximum_total_bytes: 16384,
        maximum_entries: 2,
        maximum_age_seconds: 60,
        maximum_files: 8,
        projects: vec![super::CacheProject {
            project_id: "project".into(),
            producers: vec!["builder-v1".into()],
            toolchains: vec!["rustc-reviewed-v1".into()],
            platforms: vec!["linux-x86_64".into()],
            paths: vec!["target/cache".into()],
        }],
    }
}

const TEST_WALL_MS: u64 = 1_700_000_000_000;

pub(super) fn clock() -> crate::host::Clock {
    crate::host::Clock::fixed(TEST_WALL_MS, 0)
}

pub(super) fn now() -> u64 {
    clock().wall_ms() / 1_000
}

pub(super) fn private_root() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap_or_else(|error| unreachable!("{}: {:?}", "cache fixture operation succeeds", error))
}
