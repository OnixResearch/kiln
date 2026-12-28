use base64::Engine;

pub(super) type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(super) fn profile_cfg() -> crate::cache::WorkerCacheProfile {
    crate::cache::WorkerCacheProfile {
        producer: "compiler-v1".into(),
        toolchain: "reviewed-v1".into(),
        platform: "linux-x86_64".into(),
        inputs: vec!["input".into()],
        paths: vec!["cache-output".into()],
        maximum_entry_bytes: 1024,
        maximum_files: 8,
    }
}

pub(super) fn sample_entry(files: Vec<crate::cache::CacheFile>) -> crate::cache::CacheEntry {
    crate::cache::CacheEntry {
        key: crate::cache::CacheKey {
            project_id: "project".into(),
            node_id: "build".into(),
            producer: "compiler-v1".into(),
            toolchain: "reviewed-v1".into(),
            platform: "linux-x86_64".into(),
            inputs: std::collections::BTreeMap::from([(
                "input".into(),
                blake3::hash(b"input").to_hex().to_string(),
            )]),
            paths: vec!["cache-output".into()],
        },
        files,
    }
}

pub(super) fn sample_file(path: &str, bytes: &[u8]) -> crate::cache::CacheFile {
    crate::cache::CacheFile {
        path: path.into(),
        blake3: crate::reports::Blake3Hex::of_bytes(bytes),
        body_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
    }
}
