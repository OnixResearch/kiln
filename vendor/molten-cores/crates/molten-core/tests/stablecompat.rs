//! Regression gate: the 10 `#![no_std]` Molten core crates must compile on stable Rust
//! without unconditional `#![feature(...)]`, `#![register_tool(...)]`, or `prelude_import` gates.

const STABLE_CORE_CRATES: [&str; 10] = [
    "molten-preserves-core",
    "molten-core",
    "molten-runtime-admission-core",
    "molten-raft-core",
    "molten-coordination-core",
    "molten-job-dag-core",
    "molten-dataspace-core",
    "molten-capability-authority-core",
    "molten-service-fsm-core",
    "molten-protocol-session-core",
];

fn assert_stable_lib_source(crate_name: &str, source: &str) {
    for (index, raw_line) in source.lines().enumerate() {
        let line_no = index + 1;
        let line = raw_line.trim();
        if line.starts_with("//") {
            continue;
        }
        assert!(
            !line.starts_with("#![feature("),
            "{crate_name}/src/lib.rs:{line_no} contains unconditional `#![feature(...)]`: {line}"
        );
        assert!(
            !line.starts_with("#![register_tool("),
            "{crate_name}/src/lib.rs:{line_no} contains unconditional `#![register_tool(...)]`: {line}"
        );
        assert!(
            !line.contains("prelude_import"),
            "{crate_name}/src/lib.rs:{line_no} uses nightly `prelude_import`: {line}"
        );
        if line.starts_with("#![cfg_attr(") && line.contains("feature(") {
            let has_opt_in_gate = line.contains("feature = \"tigerstyle\"") || line.contains("dylint_lib = \"octet\"");
            assert!(
                has_opt_in_gate,
                "{crate_name}/src/lib.rs:{line_no} enables a nightly `feature(...)` without an opt-in gate: {line}"
            );
        }
    }
}

#[test]
fn molten_core_lib_has_no_unconditional_nightly_features() {
    assert_stable_lib_source("molten-core", include_str!("../src/lib.rs"));
}

#[test]
fn all_ten_molten_core_crates_have_no_unconditional_nightly_features() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let Some(crates_dir) = manifest_dir.parent() else {
        return;
    };
    if !crates_dir.join("molten-preserves-core/src/lib.rs").is_file() {
        // Standalone or vendored checkout outside the Aspen workspace.
        return;
    }

    for crate_name in STABLE_CORE_CRATES {
        let lib_path = crates_dir.join(crate_name).join("src/lib.rs");
        let source = std::fs::read_to_string(&lib_path).unwrap_or_else(|error| {
            panic!("failed to read {}: {error}", lib_path.display());
        });
        assert_stable_lib_source(crate_name, &source);
    }
}
