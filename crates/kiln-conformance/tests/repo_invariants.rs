//! Executable repository invariants extracted from agent-facing prose.
//!
//! Every rule here replaces unstructured instructions in `AGENTS.md` / `CONTRIBUTING.md`
//! with a deterministic compile-time or test-time check (paired with a negative self-test).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const PURE_CORE_CRATE_DIRS: &[&str] = &[
    "crates/kiln-types",
    "crates/kiln-ci-core",
    "crates/kiln-review-core",
    "crates/kiln-impl-core",
    "crates/kiln-fleet-core",
    "crates/kiln-core",
    "crates/kiln-observe-core",
    "crates/onix-fleet-wire-core",
];

const AMBIENT_EFFECT_PATTERNS: &[&str] = &[
    "SystemTime::now",
    "Instant::now",
    "std::env::var",
    "std::env::vars",
    "std::fs::",
];

const OFF_BY_DEFAULT_EXPERIMENTAL_ADAPTERS: &[&str] = &[
    "crates/kiln-adapter-slurm",
    "crates/kiln-adapter-tangled",
    "crates/kiln-adapter-gitea",
];

const REQUIRED_CLIPPY_DENY_LINTS: &[&str] = &[
    "dbg_macro",
    "expect_used",
    "indexing_slicing",
    "panic",
    "todo",
    "unimplemented",
    "unwrap_used",
];

const FORBIDDEN_PRODUCTION_ALLOW_LINTS: &[&str] = &[
    "unwrap_used",
    "expect_used",
    "indexing_slicing",
    "unsafe_code",
    "dbg_macro",
    "todo",
    "unimplemented",
    "wildcard_enum_match_arm",
    "catch_all_on_enum",
    "foreign_enum_catch_all",
    "state_machine_exhaustiveness",
    "sentinel_fallback",
    "ignored_result",
    "unbounded_collection_growth",
    "explicit_defaults",
    "unchecked_narrowing",
    "raw_arithmetic_overflow",
    "clippy::panic",
    "cast_possible_truncation",
    "cast_sign_loss",
];

// Headless ratchet: zero embedded web UI assets under crates/kiln-web-service/src/.
const FORBIDDEN_WEB_UI_EXTENSIONS: &[&str] = &["js", "css", "html"];

// Bounded context budget for root AGENTS.md: permits the concise operational
// invariants and gate-check playbook while blocking unbounded prompt bloat.
const AGENTS_MD_MAX_BYTES: usize = 4_096;
const README_MD_MAX_BYTES: usize = 4_096;
const CONTRIBUTING_MD_MAX_BYTES: usize = 2_560;
const DOCS_MD_TOTAL_MAX_BYTES: usize = 6_144;
const RUNTIME_ASPEN_HOST_README_MAX_BYTES: usize = 2_048;
const TOOLS_RADICLE_PATCH_README_MAX_BYTES: usize = 2_048;
const SUBSYSTEM_DOCS_TOTAL_MAX_BYTES: usize = 12_288;
const PANICKING_SPLIT_AT_PATTERNS: &[&str] = &[".split_at(", ".split_at_mut("];
const FORBIDDEN_AGENTS_MD_PATTERNS: &[&str] = &[
    "Read `README.md`",
    "52 crates",
    "excludes four experimental",
];
const FORBIDDEN_STALE_DOC_PATTERNS: &[&str] = &[
    "All 52 crates",
    "excludes four experimental/off-by-default adapters (`kiln-adapter-slurm`,\n`kiln-adapter-tangled`, `kiln-adapter-pijul`",
    "Four experimental/off-by-default adapters (`kiln-adapter-slurm`,\n`kiln-adapter-tangled`, `kiln-adapter-pijul`",
];
const UNCHECKED_ATTEMPT_INCREMENT_PATTERNS: &[&str] = &[
    "attempt_count + 1",
    "attempt_count+1",
    "retry_count + 1",
    "retry_count+1",
    "attempts + 1",
];

const JJ_FORBIDDEN_FORGE_TOKENS: &[&str] = &[
    "kiln-forge-shell",
    "kiln-review-service",
    "kiln-adapter-github",
    "kiln-adapter-radicle",
    "kiln-adapter-gitea",
    "kiln-adapter-cob",
    "CollaborationPort",
    "ForgePort",
    "CobPort",
];

fn workspace_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| String::from("could not resolve workspace root from CARGO_MANIFEST_DIR"))
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("dir entry error in {}: {err}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// Strips `#[cfg(test)]` tail blocks and line comments so production code checks
/// inspect only non-test code.
fn strip_cfg_test_sections(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut lines = source.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        let is_cfg_test = trimmed == "#[cfg(test)]"
            || trimmed.starts_with("#[cfg(test)] ")
            || trimmed.starts_with("#[cfg(all(test,");
        if is_cfg_test {
            // Skip until matching closing brace of the annotated item or module,
            // or single statement ending in `;` (e.g. `#[cfg(test)] mod tests;`).
            let mut brace_depth: usize = 0;
            let mut saw_open_brace = false;
            if let Some(after_attr) = trimmed.find(")]").and_then(|pos| trimmed.get(pos + 2..)) {
                for ch in after_attr.chars() {
                    if ch == '{' {
                        brace_depth = brace_depth.saturating_add(1);
                        saw_open_brace = true;
                    } else if ch == '}' {
                        brace_depth = brace_depth.saturating_sub(1);
                    }
                }
                if (saw_open_brace && brace_depth == 0) || after_attr.trim_end().ends_with(';') {
                    continue;
                }
            }
            for skipped in lines.by_ref() {
                let s_trim = skipped.trim();
                for ch in skipped.chars() {
                    if ch == '{' {
                        brace_depth = brace_depth.saturating_add(1);
                        saw_open_brace = true;
                    } else if ch == '}' {
                        brace_depth = brace_depth.saturating_sub(1);
                    }
                }
                if !saw_open_brace && s_trim.ends_with(';') {
                    break;
                }
                if saw_open_brace && brace_depth == 0 {
                    break;
                }
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn find_ambient_effects_in_source(source: &str) -> Vec<(usize, &'static str)> {
    let prod = strip_cfg_test_sections(source);
    let mut hits = Vec::new();
    for (idx, line) in prod.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        for &pattern in AMBIENT_EFFECT_PATTERNS {
            if line.contains(pattern) {
                hits.push((idx.saturating_add(1), pattern));
            }
        }
    }
    hits
}

fn find_forbidden_allows_in_source(source: &str) -> Vec<(usize, &'static str)> {
    let prod = strip_cfg_test_sections(source);
    let mut hits = Vec::new();
    for (idx, line) in prod.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        if !(trimmed.contains("#[allow(") || trimmed.contains("#![allow(")) {
            continue;
        }
        for &lint in FORBIDDEN_PRODUCTION_ALLOW_LINTS {
            if trimmed.contains(lint) {
                hits.push((idx.saturating_add(1), lint));
            }
        }
    }
    hits
}

fn parse_toml_string_array(
    toml_src: &str,
    section: &str,
    key: &str,
) -> Result<Vec<String>, String> {
    let mut in_section = false;
    let mut collecting = false;
    let mut items = Vec::new();
    let target_header = format!("[{section}]");
    for raw_line in toml_src.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line == target_header;
            collecting = false;
            continue;
        }
        if !in_section {
            continue;
        }
        if !collecting {
            if let Some(rest) = line.strip_prefix(key) {
                let rest = rest.trim_start();
                if let Some(after_eq) = rest.strip_prefix('=') {
                    let after_eq = after_eq.trim();
                    if after_eq.starts_with('[') {
                        collecting = true;
                        extract_quoted_strings(after_eq, &mut items);
                        if after_eq.contains(']') {
                            return Ok(items);
                        }
                    }
                }
            }
        } else {
            extract_quoted_strings(line, &mut items);
            if line.contains(']') {
                return Ok(items);
            }
        }
    }
    Err(format!("missing [{section}] {key} array in Cargo.toml"))
}

fn extract_quoted_strings(fragment: &str, out: &mut Vec<String>) {
    let mut rest = fragment;
    while let Some(start) = rest.find('"') {
        let after_start = rest.get(start.saturating_add(1)..).unwrap_or("");
        let Some(end) = after_start.find('"') else {
            break;
        };
        if let Some(val) = after_start.get(..end) {
            out.push(val.to_owned());
        }
        rest = after_start.get(end.saturating_add(1)..).unwrap_or("");
    }
}

fn parse_toml_section_kv(toml_src: &str, section: &str) -> BTreeSet<(String, String)> {
    let mut in_section = false;
    let mut pairs = BTreeSet::new();
    let target_header = format!("[{section}]");
    for raw_line in toml_src.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line == target_header;
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            pairs.insert((k.trim().to_owned(), v.trim().trim_matches('"').to_owned()));
        }
    }
    pairs
}

fn check_jj_source_only(cargo_toml: &str, src_contents: &[(&str, &str)]) -> Result<(), String> {
    for &forbidden in JJ_FORBIDDEN_FORGE_TOKENS {
        if cargo_toml.contains(forbidden) {
            return Err(format!(
                "kiln-adapter-jj Cargo.toml must not reference forge/mutation token `{forbidden}`"
            ));
        }
        for &(path, content) in src_contents {
            let prod = strip_cfg_test_sections(content);
            for (line_idx, line) in prod.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") {
                    continue;
                }
                if line.contains(forbidden) {
                    return Err(format!(
                        "{path}:{} references forbidden forge/mutation token `{forbidden}`",
                        line_idx.saturating_add(1)
                    ));
                }
            }
        }
    }
    Ok(())
}

fn is_test_only_source_file(rel_path: &str) -> bool {
    rel_path.ends_with("/tests.rs")
        || rel_path.contains("/tests/")
        || rel_path.ends_with("_tests.rs")
        || rel_path == "crates/kiln-adapter-jj/src/fixtures.rs"
}

#[test]
fn core_crates_are_no_std_and_ambient_effect_free() -> Result<(), String> {
    let root = workspace_root()?;
    for &crate_dir in PURE_CORE_CRATE_DIRS {
        let lib_rs = root.join(crate_dir).join("src/lib.rs");
        let lib_src = fs::read_to_string(&lib_rs)
            .map_err(|err| format!("failed to read {}: {err}", lib_rs.display()))?;
        if !lib_src.lines().any(|l| l.trim() == "#![no_std]") {
            return Err(format!("{} must declare #![no_std]", lib_rs.display()));
        }
        let mut rs_files = Vec::new();
        collect_rs_files(&root.join(crate_dir).join("src"), &mut rs_files)?;
        for file in rs_files {
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            if is_test_only_source_file(&rel) {
                continue;
            }
            let src =
                fs::read_to_string(&file).map_err(|err| format!("failed to read {rel}: {err}"))?;
            let hits = find_ambient_effects_in_source(&src);
            if !hits.is_empty() {
                return Err(format!(
                    "pure core file {rel} calls ambient host effects: {hits:?}"
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn negative_ambient_effect_scanner_rejects_wall_clock_and_env() {
    let bad_src = r#"
pub fn decide() {
    let _now = std::time::SystemTime::now();
    let _env = std::env::var("HOME");
}
#[cfg(test)]
mod tests {
    #[test]
    fn allowed_in_test() {
        let _now = std::time::SystemTime::now();
    }
}
"#;
    let hits = find_ambient_effects_in_source(bad_src);
    assert_eq!(hits.len(), 2, "expected 2 prod hits, got {hits:?}");
}

#[test]
fn jj_adapter_is_source_only_no_forge_or_collab() -> Result<(), String> {
    let root = workspace_root()?;
    let jj_dir = root.join("crates/kiln-adapter-jj");
    let cargo_toml = fs::read_to_string(jj_dir.join("Cargo.toml"))
        .map_err(|err| format!("failed to read kiln-adapter-jj/Cargo.toml: {err}"))?;
    let mut rs_files = Vec::new();
    collect_rs_files(&jj_dir.join("src"), &mut rs_files)?;
    let mut loaded = Vec::new();
    for file in rs_files {
        let rel = file
            .strip_prefix(&root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        if is_test_only_source_file(&rel) {
            continue;
        }
        let body =
            fs::read_to_string(&file).map_err(|err| format!("failed to read {rel}: {err}"))?;
        loaded.push((rel, body));
    }
    let refs: Vec<(&str, &str)> = loaded
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_str()))
        .collect();
    check_jj_source_only(&cargo_toml, &refs)
}

#[test]
fn negative_jj_source_only_rejects_forge_or_collab() {
    let bad_toml = r#"[dependencies]
kiln-forge-shell.workspace = true
"#;
    assert!(check_jj_source_only(bad_toml, &[]).is_err());
    let bad_src = r#"impl CollaborationPort for JjAdapter {}"#;
    assert!(check_jj_source_only("", &[("crates/kiln-adapter-jj/src/cli.rs", bad_src)]).is_err());
}

#[test]
fn workspace_adapter_tiers_and_lints_floor() -> Result<(), String> {
    let root = workspace_root()?;
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|err| format!("failed to read root Cargo.toml: {err}"))?;

    let members = parse_toml_string_array(&cargo_toml, "workspace", "members")?;
    let default_members = parse_toml_string_array(&cargo_toml, "workspace", "default-members")?;

    let member_set: BTreeSet<&str> = members.iter().map(String::as_str).collect();
    let default_set: BTreeSet<&str> = default_members.iter().map(String::as_str).collect();

    for &d in &default_set {
        if !member_set.contains(d) {
            return Err(format!(
                "default-member `{d}` missing from workspace.members"
            ));
        }
    }
    for &exp in OFF_BY_DEFAULT_EXPERIMENTAL_ADAPTERS {
        if !member_set.contains(exp) {
            return Err(format!(
                "experimental adapter `{exp}` must stay in workspace.members"
            ));
        }
        if default_set.contains(exp) {
            return Err(format!(
                "experimental adapter `{exp}` must stay excluded from default-members"
            ));
        }
    }

    // Every workspace member must inherit workspace lints.
    for member in &members {
        let member_toml_path = root.join(member).join("Cargo.toml");
        let member_toml = fs::read_to_string(&member_toml_path)
            .map_err(|err| format!("failed to read {}: {err}", member_toml_path.display()))?;
        let lints_kv = parse_toml_section_kv(&member_toml, "lints");
        if !lints_kv.contains(&(String::from("workspace"), String::from("true"))) {
            return Err(format!(
                "{} must declare `[lints] workspace = true`",
                member_toml_path.display()
            ));
        }
    }

    // Workspace lint floor cannot be silently weakened.
    let rust_lints = parse_toml_section_kv(&cargo_toml, "workspace.lints.rust");
    if !rust_lints.contains(&(String::from("unsafe_code"), String::from("forbid"))) {
        return Err(String::from(
            "[workspace.lints.rust] must keep unsafe_code = \"forbid\"",
        ));
    }
    let clippy_lints = parse_toml_section_kv(&cargo_toml, "workspace.lints.clippy");
    for &lint in REQUIRED_CLIPPY_DENY_LINTS {
        if !clippy_lints.contains(&(lint.to_owned(), String::from("deny"))) {
            return Err(format!(
                "[workspace.lints.clippy] must keep {lint} = \"deny\""
            ));
        }
    }
    Ok(())
}

const PANIC_FREE_CLIPPY_LINTS: &[&str] =
    &["indexing_slicing", "panic", "unwrap_used", "expect_used"];

fn validate_workspace_panic_free_lints(root_cargo_toml: &str) -> Result<(), String> {
    let clippy_lints = parse_toml_section_kv(root_cargo_toml, "workspace.lints.clippy");
    let violations: Vec<String> = PANIC_FREE_CLIPPY_LINTS
        .iter()
        .filter(|lint| !clippy_lints.contains(&((**lint).to_owned(), String::from("deny"))))
        .map(|lint| format!("[workspace.lints.clippy] must keep {lint} = \"deny\""))
        .collect();
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations.join("\n"))
    }
}

#[test]
fn workspace_lints_forbid_indexing_slicing_and_panics() -> Result<(), String> {
    let root = workspace_root()?;
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|err| format!("failed to read root Cargo.toml: {err}"))?;
    validate_workspace_panic_free_lints(&cargo_toml)
}

#[test]
fn negative_workspace_lint_mutation_fails_closed() -> Result<(), String> {
    let root = workspace_root()?;
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|err| format!("failed to read root Cargo.toml: {err}"))?;
    validate_workspace_panic_free_lints(&cargo_toml)?;
    for &lint in PANIC_FREE_CLIPPY_LINTS {
        let denied = format!("{lint} = \"deny\"");
        for replacement in [
            format!("{lint} = \"warn\""),
            format!("{lint} = \"allow\""),
            format!("# {lint} = \"deny\""),
            String::new(),
        ] {
            let mutated = cargo_toml.replace(&denied, &replacement);
            if mutated == cargo_toml {
                return Err(format!("root Cargo.toml has no `{denied}` line to mutate"));
            }
            match validate_workspace_panic_free_lints(&mutated) {
                Err(message) if message.contains(lint) => {}
                other => {
                    return Err(format!(
                        "weakening {lint} to `{replacement}` must fail closed, got {other:?}"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Standalone Cargo lockfiles committed under `vendor/`, each pinned to the
/// SHA-256 of its exact committed bytes. Vendored producers are built through
/// the root workspace lock, so no other lockfile may appear and none of these
/// may drift (a local build or test rewriting one is a tree mutation).
const PINNED_VENDOR_CARGO_LOCKS: &[(&str, &str)] = &[
    (
        "vendor/basalt/Cargo.lock",
        "8589cb57217ccd21917ebbc2bf120f9a452d485c8accc7fc1430059311baede5",
    ),
    (
        "vendor/bounded-exec/Cargo.lock",
        "d9d91cf0ddfe3605746971992dde9e7cd0658f7044322dfa0a5b57c1947e9f04",
    ),
    (
        "vendor/heartwood-canonical/Cargo.lock",
        "1e291fa5c6f282e6249eacaeb5092d6ad0a33be330668563ae75df129bdd8aa5",
    ),
    (
        "vendor/lattice/crates/lattice-workflow-contract/Cargo.lock",
        "2b1833d367e712ee2dc046c00c80e3b1593e7e134ecb32260c36e5a6c92e9a72",
    ),
    (
        "vendor/lattice/crates/lattice-workflow-contract/transport/Cargo.lock",
        "3ca6b18bd270a91987bb850034d8913cbb0883eea21e52cefd4c8efa485027da",
    ),
    (
        "vendor/radicle-cob-git-store/Cargo.lock",
        "4de2ce9c731569a4241765ca7c5a99f9b09337667dedff89866afbf78c39d2b6",
    ),
    (
        "vendor/ucan/Cargo.lock",
        "23db40ecebc55e8723ba117106b47213f8f25c1b9982c5497a32771b13de907e",
    ),
];

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Minimal pure-Rust SHA-256 (FIPS 180-4) so the drift guard needs no new
/// dependency; returns lowercase hex.
fn sha256_hex(data: &[u8]) -> String {
    let mut state: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    let bit_len = (data.len() as u64).wrapping_mul(8);
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(64) {
        let mut w: Vec<u32> = block
            .chunks_exact(4)
            .map(|word| {
                word.iter()
                    .fold(0u32, |acc, byte| (acc << 8) | u32::from(*byte))
            })
            .collect();
        for t in 16..64usize {
            let at = |back: usize| w.get(t - back).copied().unwrap_or(0);
            let (w15, w2) = (at(15), at(2));
            let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
            let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
            let next = at(16).wrapping_add(s0).wrapping_add(at(7)).wrapping_add(s1);
            w.push(next);
        }
        let mut v = state;
        for (k, wt) in SHA256_K.iter().zip(w.iter()) {
            let [a, b, c, d, e, f, g, h] = v;
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(*k)
                .wrapping_add(*wt);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g];
        }
        for (slot, add) in state.iter_mut().zip(v) {
            *slot = slot.wrapping_add(add);
        }
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}

fn collect_vendor_cargo_locks(
    root: &Path,
    dir: &Path,
    out: &mut BTreeSet<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("dir entry error in {}: {err}", dir.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|err| format!("file type error for {}: {err}", entry.path().display()))?;
        let path = entry.path();
        if file_type.is_dir() {
            if entry.file_name() != "target" {
                collect_vendor_cargo_locks(root, &path, out)?;
            }
        } else if entry.file_name() == "Cargo.lock" {
            let relative = path
                .strip_prefix(root)
                .map_err(|err| format!("{} escaped workspace root: {err}", path.display()))?;
            out.insert(relative.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

/// Fails closed unless the found lockfile set equals no more than the pinned
/// set AND every pinned lockfile's bytes (via `read`) hash to its pinned digest.
fn validate_vendor_cargo_locks(
    found: &BTreeSet<String>,
    pinned: &[(&str, &str)],
    read: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    let unexpected: Vec<&str> = found
        .iter()
        .map(String::as_str)
        .filter(|path| !pinned.iter().any(|(pinned_path, _)| pinned_path == path))
        .collect();
    if !unexpected.is_empty() {
        return Err(format!(
            "unexpected standalone vendor lockfiles (a build or test mutated the tree; delete them): {}",
            unexpected.join(", ")
        ));
    }
    let mut drifted = Vec::new();
    for (path, expected) in pinned {
        match read(path) {
            Ok(bytes) => {
                let actual = sha256_hex(&bytes);
                if actual != *expected {
                    drifted.push(format!(
                        "{path}: expected sha256 {expected}, actual {actual}"
                    ));
                }
            }
            Err(err) => drifted.push(format!("{path}: unreadable ({err})")),
        }
    }
    if drifted.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "vendored Cargo.lock content drifted from pinned hash (restore with `git checkout -- vendor`): {}",
            drifted.join("; ")
        ))
    }
}

fn read_workspace_file(root: &Path) -> impl Fn(&str) -> Result<Vec<u8>, String> + '_ {
    move |relative| {
        let path = root.join(relative);
        fs::read(&path).map_err(|err| format!("failed to read {}: {err}", path.display()))
    }
}

#[test]
fn zero_untracked_or_drifted_vendor_lockfiles() -> Result<(), String> {
    let root = workspace_root()?;
    let mut found = BTreeSet::new();
    collect_vendor_cargo_locks(&root, &root.join("vendor"), &mut found)?;
    validate_vendor_cargo_locks(
        &found,
        PINNED_VENDOR_CARGO_LOCKS,
        &read_workspace_file(&root),
    )
}

#[test]
fn sha256_matches_fips_180_4_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    // 56 bytes: padding spills into a second block.
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn negative_vendor_lockfile_ratchet_rejects_unpinned_lockfiles() -> Result<(), String> {
    let root = workspace_root()?;
    let read = read_workspace_file(&root);
    let pinned: BTreeSet<String> = PINNED_VENDOR_CARGO_LOCKS
        .iter()
        .map(|(path, _)| (*path).to_owned())
        .collect();
    validate_vendor_cargo_locks(&pinned, PINNED_VENDOR_CARGO_LOCKS, &read)?;
    for stray in [
        "vendor/cairn/Cargo.lock",
        "vendor/durable-authority-state/Cargo.lock",
        "vendor/basalt/crates/basalt/Cargo.lock",
    ] {
        let mut polluted = pinned.clone();
        polluted.insert(stray.to_owned());
        let refusal = validate_vendor_cargo_locks(&polluted, PINNED_VENDOR_CARGO_LOCKS, &read);
        assert!(
            refusal
                .as_ref()
                .is_err_and(|message| message.contains(stray)),
            "{stray} must be rejected, got {refusal:?}"
        );
    }
    Ok(())
}

#[test]
fn negative_vendor_lockfile_content_mutation_fails_closed() -> Result<(), String> {
    let root = workspace_root()?;
    let real = read_workspace_file(&root);
    let pinned: BTreeSet<String> = PINNED_VENDOR_CARGO_LOCKS
        .iter()
        .map(|(path, _)| (*path).to_owned())
        .collect();
    for (victim, expected) in PINNED_VENDOR_CARGO_LOCKS {
        // Same path set, but one lockfile's bytes differ from the pinned content.
        let mutated = |path: &str| -> Result<Vec<u8>, String> {
            let mut bytes = real(path)?;
            if path == *victim {
                bytes.extend_from_slice(b"\n# drift\n");
            }
            Ok(bytes)
        };
        let refusal = validate_vendor_cargo_locks(&pinned, PINNED_VENDOR_CARGO_LOCKS, &mutated);
        let message = refusal
            .err()
            .ok_or_else(|| format!("mutating {victim} must fail closed"))?;
        if !message.contains(victim) || !message.contains(expected) {
            return Err(format!(
                "refusal must name {victim} and its pinned hash {expected}, got {message}"
            ));
        }
        for (other, _) in PINNED_VENDOR_CARGO_LOCKS {
            if other != victim && message.contains(other) {
                return Err(format!(
                    "refusal for {victim} must not blame {other}: {message}"
                ));
            }
        }
    }
    Ok(())
}

fn scan_dir_for_forbidden_web_ui_assets(dir: &Path, member: &str) -> Result<(), String> {
    let entries =
        fs::read_dir(dir).map_err(|err| format!("failed to read {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("dir entry error: {err}"))?;
        let path = entry.path();
        if path.is_dir() {
            scan_dir_for_forbidden_web_ui_assets(&path, member)?;
            continue;
        }
        if let Some(ext) = path.extension().and_then(|e| e.to_str())
            && FORBIDDEN_WEB_UI_EXTENSIONS.contains(&ext)
        {
            return Err(format!(
                "headless workspace invariant violated: unexpected UI asset `{}` under {member}/src/",
                path.display()
            ));
        }
    }
    Ok(())
}

fn check_members_have_no_web_ui_assets(root: &Path, members: &[String]) -> Result<(), String> {
    for member in members {
        let src_dir = root.join(member).join("src");
        if !src_dir.is_dir() {
            continue;
        }
        scan_dir_for_forbidden_web_ui_assets(&src_dir, member)?;
    }
    Ok(())
}

fn check_workspace_members_cover_crate_dirs(root: &Path, members: &[String]) -> Result<(), String> {
    let crates_dir = root.join("crates");
    let entries = fs::read_dir(&crates_dir)
        .map_err(|err| format!("failed to read {}: {err}", crates_dir.display()))?;
    let mut crate_dirs = BTreeSet::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("dir entry error in crates/: {err}"))?;
        let path = entry.path();
        if path.is_dir() && path.join("Cargo.toml").is_file() {
            let name = entry.file_name().to_string_lossy().into_owned();
            crate_dirs.insert(format!("crates/{name}"));
        }
    }

    let member_set: BTreeSet<String> = members.iter().cloned().collect();
    for crate_dir in &crate_dirs {
        if !member_set.contains(crate_dir) {
            return Err(format!(
                "orphan crate directory `{crate_dir}` is not registered in [workspace].members"
            ));
        }
    }
    for member in &member_set {
        let member_dir = root.join(member);
        if !member_dir.is_dir() || !member_dir.join("Cargo.toml").is_file() {
            return Err(format!(
                "[workspace].members entry `{member}` does not exist as a crate directory"
            ));
        }
    }
    Ok(())
}

struct TempFixtureDir(PathBuf);

impl TempFixtureDir {
    fn new(tag: &str) -> Result<Self, String> {
        static NEXT_FIXTURE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(1);
        let id = NEXT_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("kiln-repo-inv-{tag}-{}-{id}", std::process::id()));
        fs::create_dir_all(&path)
            .map_err(|err| format!("failed to create temp fixture {}: {err}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for TempFixtureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// r[verify kiln.invariants.recursive_ui_ratchet]
#[test]
fn zero_embedded_web_ui_assets_ratchet() -> Result<(), String> {
    let root = workspace_root()?;
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|err| format!("failed to read root Cargo.toml: {err}"))?;
    let members = parse_toml_string_array(&cargo_toml, "workspace", "members")?;
    check_members_have_no_web_ui_assets(&root, &members)
}

// r[verify kiln.invariants.recursive_ui_ratchet.scenario]
#[test]
fn negative_embedded_web_ui_assets_ratchet_rejects_nested_assets() -> Result<(), String> {
    for asset in ["app.js", "style.css", "index.html"] {
        let fixture = TempFixtureDir::new("ui-asset")?;
        let nested = fixture.0.join("crates/example/src/nested/sub");
        fs::create_dir_all(&nested).map_err(|err| format!("mkdir {}: {err}", nested.display()))?;
        fs::write(nested.join(asset), "/* nested asset */")
            .map_err(|err| format!("write {asset}: {err}"))?;
        let err =
            check_members_have_no_web_ui_assets(&fixture.0, &[String::from("crates/example")])
                .err()
                .ok_or_else(|| format!("expected nested {asset} to violate UI asset ratchet"))?;
        if !err.contains(asset) {
            return Err(format!(
                "expected diagnostic mentioning `{asset}`, got `{err}`"
            ));
        }
    }
    Ok(())
}

// r[verify kiln.invariants.orphan_crate_guard]
#[test]
fn workspace_members_cover_all_crate_dirs() -> Result<(), String> {
    let root = workspace_root()?;
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|err| format!("failed to read root Cargo.toml: {err}"))?;
    let members = parse_toml_string_array(&cargo_toml, "workspace", "members")?;
    check_workspace_members_cover_crate_dirs(&root, &members)
}

// r[verify kiln.invariants.orphan_crate_guard.scenario]
#[test]
fn negative_orphan_crate_guard_rejects_unlisted_crate_dir() -> Result<(), String> {
    let fixture = TempFixtureDir::new("orphan-crate")?;
    let listed = fixture.0.join("crates/listed-crate");
    let orphan = fixture.0.join("crates/kiln-rio-terminal");
    fs::create_dir_all(&listed).map_err(|err| format!("mkdir listed: {err}"))?;
    fs::create_dir_all(&orphan).map_err(|err| format!("mkdir orphan: {err}"))?;
    fs::write(
        listed.join("Cargo.toml"),
        "[package]\nname = \"listed-crate\"\n",
    )
    .map_err(|err| format!("write listed Cargo.toml: {err}"))?;
    fs::write(
        orphan.join("Cargo.toml"),
        "[package]\nname = \"kiln-rio-terminal\"\n",
    )
    .map_err(|err| format!("write orphan Cargo.toml: {err}"))?;

    let err = check_workspace_members_cover_crate_dirs(
        &fixture.0,
        &[String::from("crates/listed-crate")],
    )
    .err()
    .ok_or_else(|| String::from("expected unlisted orphan crate dir to fail guard"))?;
    if !err.contains("crates/kiln-rio-terminal") {
        return Err(format!(
            "expected diagnostic naming `crates/kiln-rio-terminal`, got `{err}`"
        ));
    }

    let missing_err = check_workspace_members_cover_crate_dirs(
        &fixture.0,
        &[
            String::from("crates/listed-crate"),
            String::from("crates/kiln-rio-terminal"),
            String::from("crates/ghost-member"),
        ],
    )
    .err()
    .ok_or_else(|| String::from("expected missing workspace member dir to fail guard"))?;
    if !missing_err.contains("crates/ghost-member") {
        return Err(format!(
            "expected diagnostic naming `crates/ghost-member`, got `{missing_err}`"
        ));
    }
    Ok(())
}

#[test]
fn zero_production_bug_class_lint_suppressions() -> Result<(), String> {
    let root = workspace_root()?;
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|err| format!("failed to read root Cargo.toml: {err}"))?;
    let members = parse_toml_string_array(&cargo_toml, "workspace", "members")?;
    let mut violations = Vec::new();

    for member in members {
        let src_dir = root.join(&member).join("src");
        if !src_dir.is_dir() {
            continue;
        }
        let mut rs_files = Vec::new();
        collect_rs_files(&src_dir, &mut rs_files)?;
        for file in rs_files {
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            if is_test_only_source_file(&rel) {
                continue;
            }
            let src =
                fs::read_to_string(&file).map_err(|err| format!("failed to read {rel}: {err}"))?;
            for (line, lint) in find_forbidden_allows_in_source(&src) {
                violations.push(format!("{rel}:{line} forbids #[allow(...{lint}...)]"));
            }
        }
    }

    if !violations.is_empty() {
        return Err(format!(
            "production bug-class lint suppressions found:\n{}",
            violations.join("\n")
        ));
    }
    Ok(())
}

#[test]
fn negative_lint_suppression_scanner_rejects_bug_class_allows() {
    let bad_src = r#"
#[allow(clippy::unwrap_used)]
pub fn bad_one() {}

#[allow(octet::sentinel_fallback)]
pub fn bad_two() {}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn bad_three(v: f64) -> u64 { v as u64 }

#[cfg(test)]
mod tests {
    #[allow(clippy::unwrap_used)]
    #[test]
    fn ok_in_cfg_test() {}
}
"#;
    let hits = find_forbidden_allows_in_source(bad_src);
    assert_eq!(
        hits.len(),
        4,
        "expected 4 prod suppression hits (unwrap_used, sentinel_fallback, cast_possible_truncation, cast_sign_loss), got {hits:?}"
    );
}

/// Hardened workspace crates where production `src/` must contain zero `unreachable!()`.
const ZERO_UNREACHABLE_HARDENED_CRATES: &[&str] = &[
    "crates/kiln-adapter-egglog",
    "crates/kiln-forge-shell",
    "crates/kiln-adapter-radicle",
    "crates/kiln-hosted",
    "crates/kiln-workspace-branchfs",
    "crates/kiln-radicle-ci",
    "crates/onix-fleet-wire-core",
    "crates/kiln-adapter-zulip",
    "crates/kiln-core",
    "crates/kiln-observe-core",
    "crates/kiln-codec",
    "crates/kiln-fleet-core",
    "crates/kiln-fleet",
    "crates/kiln-conformance",
];

/// Downward-only workspace ceiling for remaining production `unreachable!()` sites
/// outside test suites/fixtures. Only decrease this bound as crates are hardened.
const MAX_PRODUCTION_UNREACHABLE_CALLS: usize = 13;

fn is_test_harness_source_file(rel_path: &str) -> bool {
    is_test_only_source_file(rel_path)
        || rel_path.contains("/test_suites/")
        || rel_path.contains("/suite/")
        || rel_path.contains("/spec/")
        || rel_path.contains("/checks/")
        || rel_path.ends_with("/test_support.rs")
        || rel_path.ends_with("/fixtures.rs")
        || rel_path.ends_with("/suite.rs")
        || rel_path.ends_with("/spec.rs")
        || rel_path.ends_with("/leasetests.rs")
        || rel_path.ends_with("/mock.rs")
        || rel_path.ends_with("/project_build_support.rs")
}

fn find_production_unreachable_calls(source: &str) -> Vec<usize> {
    let prod = strip_cfg_test_sections(source);
    let mut hits = Vec::new();
    for (idx, line) in prod.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        if line.contains("unreachable!(") {
            hits.push(idx.saturating_add(1));
        }
    }
    hits
}

fn validate_production_unreachable_ratchet(
    files: &[(&str, &str)],
    hardened_crates: &[&str],
    max_total: usize,
) -> Result<(), String> {
    let mut hardened_violations = Vec::new();
    let mut all_hits = Vec::new();
    for &(rel, src) in files {
        if is_test_harness_source_file(rel) {
            continue;
        }
        let is_hardened = hardened_crates
            .iter()
            .any(|crate_dir| rel.starts_with(&format!("{crate_dir}/src/")));
        for line in find_production_unreachable_calls(src) {
            let loc = format!("{rel}:{line}");
            if is_hardened {
                hardened_violations.push(format!(
                    "{loc} forbids production unreachable!() in hardened crate"
                ));
            }
            all_hits.push(loc);
        }
    }
    if !hardened_violations.is_empty() {
        return Err(format!(
            "production unreachable!() found in hardened crates:\n{}",
            hardened_violations.join("\n")
        ));
    }
    if all_hits.len() > max_total {
        return Err(format!(
            "production unreachable!() ceiling exceeded: {} > {max_total}:\n{}",
            all_hits.len(),
            all_hits.join("\n")
        ));
    }
    Ok(())
}

#[test]
fn production_unreachable_ratchet_holds_and_hardened_crates_are_zero() -> Result<(), String> {
    let root = workspace_root()?;
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|err| format!("failed to read root Cargo.toml: {err}"))?;
    let members = parse_toml_string_array(&cargo_toml, "workspace", "members")?;
    let mut loaded = Vec::new();
    for member in members {
        let src_dir = root.join(&member).join("src");
        if !src_dir.is_dir() {
            continue;
        }
        let mut rs_files = Vec::new();
        collect_rs_files(&src_dir, &mut rs_files)?;
        for file in rs_files {
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            let src =
                fs::read_to_string(&file).map_err(|err| format!("failed to read {rel}: {err}"))?;
            loaded.push((rel, src));
        }
    }
    let refs: Vec<(&str, &str)> = loaded
        .iter()
        .map(|(rel, src)| (rel.as_str(), src.as_str()))
        .collect();
    validate_production_unreachable_ratchet(
        &refs,
        ZERO_UNREACHABLE_HARDENED_CRATES,
        MAX_PRODUCTION_UNREACHABLE_CALLS,
    )
}

#[test]
fn negative_production_unreachable_ratchet_fails_closed() {
    let bad_hardened = r#"
pub fn bad() {
    unreachable!("boom");
}
#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn allowed_in_cfg_all_test() {
        let _ = Ok::<(), ()>(()).unwrap_or_else(|_| unreachable!());
    }
}
"#;
    let err = validate_production_unreachable_ratchet(
        &[("crates/kiln-hosted/src/guest_move.rs", bad_hardened)],
        ZERO_UNREACHABLE_HARDENED_CRATES,
        10,
    )
    .err()
    .unwrap_or_default();
    assert!(
        err.contains("crates/kiln-hosted/src/guest_move.rs:3"),
        "expected hardened crate refusal on line 3, got `{err}`"
    );

    let ceiling_err = validate_production_unreachable_ratchet(
        &[("crates/example/src/lib.rs", bad_hardened)],
        ZERO_UNREACHABLE_HARDENED_CRATES,
        0,
    )
    .err()
    .unwrap_or_default();
    assert!(
        ceiling_err.contains("ceiling exceeded"),
        "expected ceiling exceeded error, got `{ceiling_err}`"
    );
}

fn validate_agents_md(content: &str) -> Result<(), String> {
    if content.len() > AGENTS_MD_MAX_BYTES {
        return Err(format!(
            "AGENTS.md exceeds minimal context budget: {} > {AGENTS_MD_MAX_BYTES} bytes",
            content.len()
        ));
    }
    for &pat in FORBIDDEN_AGENTS_MD_PATTERNS {
        if content.contains(pat) {
            return Err(format!(
                "AGENTS.md contains forbidden bloat/stale pattern `{pat}`"
            ));
        }
    }
    Ok(())
}

fn find_unchecked_attempt_increments(source: &str) -> Vec<(usize, &'static str)> {
    let prod = strip_cfg_test_sections(source);
    let mut hits = Vec::new();
    for (idx, line) in prod.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        for &pat in UNCHECKED_ATTEMPT_INCREMENT_PATTERNS {
            if line.contains(pat) {
                hits.push((idx.saturating_add(1), pat));
            }
        }
    }
    hits
}

fn validate_doc_has_no_stale_tier_claims(path: &str, content: &str) -> Result<(), String> {
    for &pat in FORBIDDEN_STALE_DOC_PATTERNS {
        if content.contains(pat) {
            return Err(format!("{path} contains stale adapter-tier claim `{pat}`"));
        }
    }
    Ok(())
}

#[test]
fn root_agents_md_stays_minimal_and_stale_free() -> Result<(), String> {
    let root = workspace_root()?;
    let content = fs::read_to_string(root.join("AGENTS.md"))
        .map_err(|err| format!("failed to read AGENTS.md: {err}"))?;
    validate_agents_md(&content)
}

#[test]
fn negative_agents_md_ratchet_rejects_bloat_and_stale_claims() {
    let bloated = "x".repeat(AGENTS_MD_MAX_BYTES.saturating_add(1));
    assert!(validate_agents_md(&bloated).is_err());
    assert!(validate_agents_md("Read `README.md` before changing this repository.").is_err());
    assert!(validate_agents_md("Keep all 52 crates in workspace.members.").is_err());
}

#[test]
fn pure_core_attempt_counters_use_checked_arithmetic() -> Result<(), String> {
    let root = workspace_root()?;
    let mut violations = Vec::new();
    for &crate_dir in PURE_CORE_CRATE_DIRS {
        let mut rs_files = Vec::new();
        collect_rs_files(&root.join(crate_dir).join("src"), &mut rs_files)?;
        for file in rs_files {
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            if is_test_only_source_file(&rel) {
                continue;
            }
            let src =
                fs::read_to_string(&file).map_err(|err| format!("failed to read {rel}: {err}"))?;
            for (line, pat) in find_unchecked_attempt_increments(&src) {
                violations.push(format!(
                    "{rel}:{line} uses unchecked `{pat}`; use checked_add/saturating_add"
                ));
            }
        }
    }
    if !violations.is_empty() {
        return Err(format!(
            "unchecked attempt-counter arithmetic found in pure core:\n{}",
            violations.join("\n")
        ));
    }
    Ok(())
}

#[test]
fn negative_attempt_counter_scanner_rejects_raw_plus_one() {
    let bad_src = r#"
pub fn next(attempt_count: u32) -> u32 {
    attempt_count + 1
}
#[cfg(test)]
mod tests {
    #[test]
    fn ignored_in_test() {
        let attempt_count = 1u32;
        let _ = attempt_count + 1;
    }
}
"#;
    let hits = find_unchecked_attempt_increments(bad_src);
    assert_eq!(hits.len(), 1, "expected 1 prod hit, got {hits:?}");
}

#[test]
fn maintained_docs_have_no_stale_adapter_tier_claims() -> Result<(), String> {
    let root = workspace_root()?;
    for rel in [
        "README.md",
        "CONTRIBUTING.md",
        "docs/README.md",
        "docs/operator.md",
    ] {
        let content = fs::read_to_string(root.join(rel))
            .map_err(|err| format!("failed to read {rel}: {err}"))?;
        validate_doc_has_no_stale_tier_claims(rel, &content)?;
    }
    Ok(())
}

#[test]
fn negative_stale_doc_scanner_rejects_52_crates_claim() {
    assert!(validate_doc_has_no_stale_tier_claims("README.md", "All 52 crates remain.").is_err());
}

const REQUIRED_COMPILE_TIME_SAFETY_DENIES: &[&str] = &[
    "clippy::wildcard_enum_match_arm",
    "clippy::arithmetic_side_effects",
    "clippy::cast_possible_truncation",
];

/// The compile-time safety floor: the four Wave 4A cores plus the eight
/// foundational crates added by the shared-engine adoption change. Shrinking
/// this list fails `negative_core_safety_denies_and_octet_scope_fail_closed`.
const SAFETY_FLOOR_CRATES: &[&str] = &[
    "kiln-ci-core",
    "kiln-review-core",
    "kiln-impl-core",
    "kiln-fleet-core",
    "kiln-types",
    "kiln-codec",
    "kiln-observe-core",
    "kiln-build-graph",
    "kiln-nix-store",
    "kiln-provider-api",
    "kiln-forge-shell",
    "kiln-http-shell",
];

fn check_crate_safety_denies(rel: &str, src: &str) -> Result<(), String> {
    for &required in REQUIRED_COMPILE_TIME_SAFETY_DENIES {
        if !src.contains(required) {
            return Err(format!(
                "{rel} must keep compile-time deny for `{required}`"
            ));
        }
    }
    Ok(())
}

fn check_octet_scope_covers_packages(
    expected_packages: &BTreeSet<String>,
    default_scope: &[String],
) -> Result<(), String> {
    let mut covered = BTreeSet::new();
    let mut iter = default_scope.iter();
    while let Some(arg) = iter.next() {
        if (arg == "-p" || arg == "--package")
            && let Some(pkg) = iter.next()
        {
            covered.insert(pkg.clone());
        }
    }
    let missing: Vec<&str> = expected_packages
        .iter()
        .filter(|pkg| !covered.contains(pkg.as_str()))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "[workspace.metadata.octet].default_scope is missing workspace default-members: {}",
            missing.join(", ")
        ));
    }
    Ok(())
}

// r[verify kiln.assurance.core_safety_denies]
#[test]
fn foundational_crates_keep_compile_time_safety_denies() -> Result<(), String> {
    let root = workspace_root()?;
    for krate in SAFETY_FLOOR_CRATES {
        let rel = format!("crates/{krate}/src/lib.rs");
        let src = fs::read_to_string(root.join(&rel))
            .map_err(|err| format!("failed to read {rel}: {err}"))?;
        check_crate_safety_denies(&rel, &src)?;
    }
    for rel in [
        "crates/kiln-types/src/lib.rs",
        "crates/kiln-ci-core/src/lib.rs",
        "crates/kiln-review-core/src/lib.rs",
        "crates/kiln-impl-core/src/lib.rs",
        "crates/kiln-fleet-core/src/lib.rs",
        "crates/kiln-core/src/lib.rs",
        "crates/kiln-observe-core/src/lib.rs",
        "crates/kiln-provider-api/src/lib.rs",
        "crates/kiln-codec/src/lib.rs",
        "crates/kiln-radicle-source-contract/src/lib.rs",
        "crates/kiln-standalone/src/lib.rs",
        "crates/kiln-http-shell/src/lib.rs",
        "crates/kiln-highlight/src/lib.rs",
        "crates/kiln-nix-store/src/lib.rs",
        "crates/kiln-nix-build/src/lib.rs",
        "crates/kiln-adapter-cob/src/lib.rs",
        "crates/kiln-adapter-remote/src/lib.rs",
        "crates/kiln-adapter-cdevents/src/lib.rs",
        "crates/kiln-adapter-opentelemetry/src/lib.rs",
        "crates/kiln-adapter-valence/src/lib.rs",
        "crates/kiln-adapter-webhook/src/lib.rs",
        "crates/kiln-adapter-nix/src/lib.rs",
        "crates/kiln-adapter-nix-eval/src/lib.rs",
        "crates/kiln-adapter-patchgate/src/lib.rs",
        "crates/kiln-adapter-jj/src/lib.rs",
        "crates/kiln-adapter-mantle/src/lib.rs",
        "crates/kiln-adapter-swarm/src/lib.rs",
    ] {
        let src = fs::read_to_string(root.join(rel))
            .map_err(|err| format!("failed to read {rel}: {err}"))?;
        check_crate_safety_denies(rel, &src)?;
    }
    Ok(())
}

// r[verify kiln.assurance.core_safety_denies]
#[test]
fn octet_default_scope_covers_all_default_members() -> Result<(), String> {
    let root = workspace_root()?;
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|err| format!("failed to read root Cargo.toml: {err}"))?;
    let default_members = parse_toml_string_array(&cargo_toml, "workspace", "default-members")?;
    let default_scope =
        parse_toml_string_array(&cargo_toml, "workspace.metadata.octet", "default_scope")?;
    let mut expected_packages = BTreeSet::new();
    for member in &default_members {
        let member_toml_path = root.join(member).join("Cargo.toml");
        let member_toml = fs::read_to_string(&member_toml_path)
            .map_err(|err| format!("failed to read {}: {err}", member_toml_path.display()))?;
        let pkg_kv = parse_toml_section_kv(&member_toml, "package");
        let pkg_name = pkg_kv
            .iter()
            .find(|(k, _)| k == "name")
            .map(|(_, v)| v.clone())
            .ok_or_else(|| format!("{} is missing [package] name", member_toml_path.display()))?;
        expected_packages.insert(pkg_name);
    }
    check_octet_scope_covers_packages(&expected_packages, &default_scope)
}

// r[verify kiln.assurance.core_safety_denies.scenario]
#[test]
fn negative_core_safety_denies_and_octet_scope_fail_closed() {
    let missing_deny = "#![no_std]\n#![cfg_attr(not(test), deny(clippy::wildcard_enum_match_arm, clippy::arithmetic_side_effects))]\n";
    let deny_err = check_crate_safety_denies("crates/kiln-ci-core/src/lib.rs", missing_deny)
        .err()
        .unwrap_or_default();
    assert!(
        deny_err.contains("clippy::cast_possible_truncation"),
        "expected missing deny diagnostic, got `{deny_err}`"
    );

    assert_eq!(
        SAFETY_FLOOR_CRATES.len(),
        12,
        "the safety floor covers the four Wave 4A cores and eight foundational crates"
    );
    let root = workspace_root().unwrap_or_default();
    for krate in SAFETY_FLOOR_CRATES {
        let rel = format!("crates/{krate}/src/lib.rs");
        let src = fs::read_to_string(root.join(&rel)).unwrap_or_default();
        assert!(
            check_crate_safety_denies(&rel, &src).is_ok(),
            "{rel} must satisfy the safety floor before it is mutated"
        );
        for &required in REQUIRED_COMPILE_TIME_SAFETY_DENIES {
            let stripped = src.replace(required, "clippy::removed");
            let err = check_crate_safety_denies(&rel, &stripped)
                .err()
                .unwrap_or_default();
            assert!(
                err.contains(required) && err.contains(&rel),
                "{rel} without `{required}` must fail closed, got `{err}`"
            );
        }
    }

    let expected = BTreeSet::from([
        String::from("kiln-ci-core"),
        String::from("kiln-review-core"),
    ]);
    let partial_scope = vec![String::from("-p"), String::from("kiln-ci-core")];
    let scope_err = check_octet_scope_covers_packages(&expected, &partial_scope)
        .err()
        .unwrap_or_default();
    assert!(
        scope_err.contains("kiln-review-core"),
        "expected uncovered default-member diagnostic, got `{scope_err}`"
    );
}

// r[impl kiln.lattice.runtime_pin]
// r[verify kiln.toolchain.pin.scenario.shell]
// r[verify kiln.toolchain.pin.scenario.older]
#[test]
fn toolchain_and_lattice_runtime_pins_match_workspace() -> Result<(), String> {
    let root = workspace_root()?;
    let toolchain = fs::read_to_string(root.join("rust-toolchain.toml"))
        .map_err(|err| format!("failed to read rust-toolchain.toml: {err}"))?;
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|err| format!("failed to read Cargo.toml: {err}"))?;

    let tc_kv = parse_toml_section_kv(&toolchain, "toolchain");
    let channel = tc_kv
        .iter()
        .find(|(k, _)| k == "channel")
        .map(|(_, v)| v.as_str())
        .ok_or_else(|| String::from("rust-toolchain.toml missing channel"))?;
    let ws_pkg = parse_toml_section_kv(&cargo_toml, "workspace.package");
    let rust_version = ws_pkg
        .iter()
        .find(|(k, _)| k == "rust-version")
        .map(|(_, v)| v.as_str())
        .ok_or_else(|| String::from("Cargo.toml missing [workspace.package] rust-version"))?;
    if channel != rust_version {
        return Err(format!(
            "rust-toolchain.toml channel `{channel}` != Cargo.toml rust-version `{rust_version}`"
        ));
    }
    if !root
        .join("vendor/lattice/crates/lattice-workflow-contract/Cargo.toml")
        .is_file()
    {
        return Err(String::from(
            "pinned vendored lattice-workflow-contract crate is missing",
        ));
    }
    Ok(())
}

fn collect_md_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("dir entry error in {}: {err}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            collect_md_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
            out.push(path);
        }
    }
    Ok(())
}

fn extract_relative_md_links(markdown: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut rest = markdown;
    while let Some(open) = rest.find("](") {
        let after = rest.get(open.saturating_add(2)..).unwrap_or("");
        let Some(close) = after.find(')') else {
            break;
        };
        let raw_target = after.get(..close).unwrap_or("").trim();
        let target = raw_target
            .split_whitespace()
            .next()
            .unwrap_or("")
            .split('#')
            .next()
            .unwrap_or("");
        if !target.is_empty()
            && !target.starts_with("http://")
            && !target.starts_with("https://")
            && !target.starts_with("mailto:")
        {
            links.push(target.to_owned());
        }
        rest = after.get(close.saturating_add(1)..).unwrap_or("");
    }
    links
}

fn check_broken_links_in_markdown(base_dir: &Path, rel_file: &str, markdown: &str) -> Vec<String> {
    let mut broken = Vec::new();
    for target in extract_relative_md_links(markdown) {
        if !base_dir.join(&target).exists() {
            broken.push(format!("{rel_file} -> {target}"));
        }
    }
    broken
}

#[test]
fn maintained_markdown_has_zero_broken_relative_links() -> Result<(), String> {
    let root = workspace_root()?;
    let mut files = vec![
        root.join("AGENTS.md"),
        root.join("README.md"),
        root.join("CONTRIBUTING.md"),
        root.join("LICENSES.md"),
        root.join("SECURITY.md"),
        root.join("CODE_OF_CONDUCT.md"),
    ];
    for subdir in [
        "docs",
        "runtime",
        "tools",
        "runbooks",
        "checks",
        "fixtures",
        "cairn-policy",
    ] {
        let dir = root.join(subdir);
        if dir.is_dir() {
            collect_md_files(&dir, &mut files)?;
        }
    }

    let mut broken = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let body =
            fs::read_to_string(&file).map_err(|err| format!("failed to read {rel}: {err}"))?;
        let base_dir = file.parent().unwrap_or(&root);
        broken.extend(check_broken_links_in_markdown(base_dir, &rel, &body));
    }
    if !broken.is_empty() {
        return Err(format!(
            "broken relative markdown links found:\n{}",
            broken.join("\n")
        ));
    }
    Ok(())
}

#[test]
fn negative_broken_link_scanner_rejects_missing_target() -> Result<(), String> {
    let root = workspace_root()?;
    let broken = check_broken_links_in_markdown(
        &root,
        "README.md",
        "See [missing](docs/definitely-does-not-exist.md) and [ok](AGENTS.md) and [ext](https://example.com).",
    );
    assert_eq!(
        broken,
        vec![String::from(
            "README.md -> docs/definitely-does-not-exist.md"
        )]
    );
    Ok(())
}

#[test]
fn docs_and_readme_byte_budget_ratchet() -> Result<(), String> {
    let root = workspace_root()?;
    let readme_len = fs::metadata(root.join("README.md"))
        .map_err(|err| format!("stat README.md: {err}"))?
        .len() as usize;
    if readme_len > README_MD_MAX_BYTES {
        return Err(format!(
            "README.md exceeds byte budget: {readme_len} > {README_MD_MAX_BYTES}"
        ));
    }
    let contributing_len = fs::metadata(root.join("CONTRIBUTING.md"))
        .map_err(|err| format!("stat CONTRIBUTING.md: {err}"))?
        .len() as usize;
    if contributing_len > CONTRIBUTING_MD_MAX_BYTES {
        return Err(format!(
            "CONTRIBUTING.md exceeds byte budget: {contributing_len} > {CONTRIBUTING_MD_MAX_BYTES}"
        ));
    }
    let mut doc_mds = Vec::new();
    collect_md_files(&root.join("docs"), &mut doc_mds)?;
    let mut total_bytes: usize = 0;
    for path in doc_mds {
        let len = fs::metadata(&path)
            .map_err(|err| format!("stat {}: {err}", path.display()))?
            .len() as usize;
        total_bytes = total_bytes.saturating_add(len);
    }
    if total_bytes > DOCS_MD_TOTAL_MAX_BYTES {
        return Err(format!(
            "docs/**/*.md exceeds downward byte ratchet: {total_bytes} > {DOCS_MD_TOTAL_MAX_BYTES}"
        ));
    }
    let aspen_readme_len = fs::metadata(root.join("runtime/kiln-aspen-host/README.md"))
        .map_err(|err| format!("stat runtime/kiln-aspen-host/README.md: {err}"))?
        .len() as usize;
    if aspen_readme_len > RUNTIME_ASPEN_HOST_README_MAX_BYTES {
        return Err(format!(
            "runtime/kiln-aspen-host/README.md exceeds byte budget: {aspen_readme_len} > {RUNTIME_ASPEN_HOST_README_MAX_BYTES}"
        ));
    }
    let radicle_patch_readme_len = fs::metadata(root.join("tools/radicle-patch/README.md"))
        .map_err(|err| format!("stat tools/radicle-patch/README.md: {err}"))?
        .len() as usize;
    if radicle_patch_readme_len > TOOLS_RADICLE_PATCH_README_MAX_BYTES {
        return Err(format!(
            "tools/radicle-patch/README.md exceeds byte budget: {radicle_patch_readme_len} > {TOOLS_RADICLE_PATCH_README_MAX_BYTES}"
        ));
    }
    let mut subsystem_mds = Vec::new();
    for subdir in ["runtime", "tools", "runbooks"] {
        let dir = root.join(subdir);
        if dir.is_dir() {
            collect_md_files(&dir, &mut subsystem_mds)?;
        }
    }
    let mut subsystem_bytes: usize = 0;
    for path in subsystem_mds {
        let len = fs::metadata(&path)
            .map_err(|err| format!("stat {}: {err}", path.display()))?
            .len() as usize;
        subsystem_bytes = subsystem_bytes.saturating_add(len);
    }
    if subsystem_bytes > SUBSYSTEM_DOCS_TOTAL_MAX_BYTES {
        return Err(format!(
            "runtime/+tools/+runbooks/ markdown exceeds byte ratchet: {subsystem_bytes} > {SUBSYSTEM_DOCS_TOTAL_MAX_BYTES}"
        ));
    }
    Ok(())
}

fn find_panicking_split_at_calls(source: &str) -> Vec<(usize, &'static str)> {
    let prod = strip_cfg_test_sections(source);
    let mut hits = Vec::new();
    for (idx, line) in prod.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        for &pat in PANICKING_SPLIT_AT_PATTERNS {
            if line.contains(pat) {
                hits.push((idx.saturating_add(1), pat));
            }
        }
    }
    hits
}

/// Pre-existing out-of-scope `.split_at(` sites inherited from base `178486f9`.
/// Downward-only baseline: delete each entry as soon as the owning crate migrates
/// to `split_at_checked` / `.get(..)`. Any new file or higher count fails closed.
const LEGACY_SPLIT_AT_MAX_BY_FILE: &[(&str, usize)] =
    &[("crates/kiln-adapter-iroh/src/p2p_pool_transport.rs", 1)];

#[test]
fn workspace_forbids_panicking_split_at() -> Result<(), String> {
    let root = workspace_root()?;
    let mut violations = Vec::new();
    let entries = fs::read_dir(root.join("crates"))
        .map_err(|err| format!("failed to read crates/: {err}"))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("dir entry error in crates/: {err}"))?;
        let src_dir = entry.path().join("src");
        if !src_dir.is_dir() {
            continue;
        }
        let mut rs_files = Vec::new();
        collect_rs_files(&src_dir, &mut rs_files)?;
        for file in rs_files {
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            if is_test_only_source_file(&rel) {
                continue;
            }
            let src =
                fs::read_to_string(&file).map_err(|err| format!("failed to read {rel}: {err}"))?;
            let hits = find_panicking_split_at_calls(&src);
            let allowed = LEGACY_SPLIT_AT_MAX_BY_FILE
                .iter()
                .find(|(path, _)| *path == rel)
                .map_or(0, |(_, max)| *max);
            if hits.len() > allowed {
                for (line, pat) in hits {
                    violations.push(format!(
                        "{rel}:{line} calls panicking `{pat}`; use split_at_checked / get"
                    ));
                }
            }
        }
    }
    if !violations.is_empty() {
        return Err(format!(
            "panicking split_at calls found in workspace crates:\n{}",
            violations.join("\n")
        ));
    }
    Ok(())
}

#[test]
fn negative_split_at_scanner_rejects_panicking_split_at() {
    let bad_src = r#"
pub fn cut(s: &str, n: usize) -> (&str, &str) {
    s.split_at(n)
}
#[cfg(test)]
mod tests {
    #[test]
    fn allowed_in_test() {
        let _ = "ab".split_at(1);
    }
}
"#;
    let hits = find_panicking_split_at_calls(bad_src);
    assert_eq!(hits.len(), 1, "expected 1 prod split_at hit, got {hits:?}");
}

const ZERO_PYTHON_POSIX_SKIP_DIRS: &[&str] = &["target", "vendor", ".git", ".jj", "node_modules"];

const ZERO_PYTHON_INVOCATION_PREFIXES: &[&str] = &[
    "workflows/",
    "tools/",
    "scripts/",
    "runtime/",
    "runbooks/",
    "tests/",
    "fixtures/",
    "checks/",
];

const ZERO_POSIX_INVOCATION_PREFIXES: &[&str] = &[
    "workflows/",
    "tools/",
    "scripts/",
    "runbooks/",
    "fixtures/",
    "tests/",
];

const ZERO_POSIX_INVOCATION_PATTERNS: &[&str] = &[
    "set -euo pipefail",
    "set -uo pipefail",
    "#!/bin/sh",
    "#!/usr/bin/env sh",
    "#!/bin/bash",
    "#!/usr/bin/env bash",
    "bash ",
];

const PORTABLE_CLI_TOOL_DIRS: &[&str] = &[
    "crates/kiln-cli/src/gc_tools",
    "crates/kiln-cli/src/ops_tools",
    "crates/kiln-cli/src/repo_tools",
    "crates/kiln-cli/src/seed_runbook",
];

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn contains_word(line: &str, needle: &str) -> bool {
    let bytes = line.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = line.get(start..).and_then(|s| s.find(needle)) {
        let idx = start.saturating_add(rel);
        let before_ok = idx == 0
            || bytes
                .get(idx.saturating_sub(1))
                .is_none_or(|&b| !is_ident_byte(b));
        let end = idx.saturating_add(needle.len());
        let after_ok = bytes.get(end).is_none_or(|&b| !is_ident_byte(b));
        if before_ok && after_ok {
            return true;
        }
        start = idx.saturating_add(1);
    }
    false
}

fn contains_python_word(line: &str) -> bool {
    contains_word(line, "python") || contains_word(line, "python3")
}

fn has_forbidden_shebang_bytes(prefix: &[u8]) -> bool {
    if !prefix.starts_with(b"#!") {
        return false;
    }
    let line_end = prefix
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(prefix.len());
    let first_line =
        String::from_utf8_lossy(prefix.get(..line_end).unwrap_or(prefix)).to_ascii_lowercase();
    contains_python_word(&first_line)
        || contains_word(&first_line, "sh")
        || contains_word(&first_line, "bash")
        || contains_word(&first_line, "dash")
        || contains_word(&first_line, "ash")
}

fn is_python_invocation_checked_path(rel: &str) -> bool {
    if rel == "flake.nix" {
        return true;
    }
    if rel.starts_with("checks/structural-corpus/") || rel.ends_with(".md") {
        return false;
    }
    ZERO_PYTHON_INVOCATION_PREFIXES
        .iter()
        .any(|prefix| rel.starts_with(prefix))
}

fn is_posix_invocation_checked_path(rel: &str) -> bool {
    if rel.ends_with(".md") || rel == "fixtures/workspace-corpus/corpus.json" {
        return false;
    }
    ZERO_POSIX_INVOCATION_PREFIXES
        .iter()
        .any(|prefix| rel.starts_with(prefix))
}

fn find_forbidden_python_or_posix_invocations(rel: &str, content: &str) -> Vec<(usize, String)> {
    let check_python = is_python_invocation_checked_path(rel);
    let check_posix = is_posix_invocation_checked_path(rel);
    if !check_python && !check_posix {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let line_no = idx.saturating_add(1);
        if check_posix {
            for &pat in ZERO_POSIX_INVOCATION_PATTERNS {
                if line.contains(pat) {
                    hits.push((line_no, format!("POSIX pattern `{pat}` in `{trimmed}`")));
                }
            }
        }
        if trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        // Upstream Unikraft's plat/kvm/Linker.uk runs its own vendored build helper at link time.
        if rel == "runtime/unikernel/default.nix" && trimmed == "python3" {
            continue;
        }
        if check_python && (line.contains("pkgs.python") || contains_python_word(line)) {
            hits.push((line_no, format!("Python reference `{trimmed}`")));
        }
    }
    hits
}

fn find_unix_only_imports(source: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    for (idx, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        if line.contains("std::os::unix") || line.contains("os::unix::") {
            hits.push(idx.saturating_add(1));
        }
    }
    hits
}

/// Pre-existing out-of-scope POSIX invocation hits in `workflows/derive-world-*.ncl`
/// inherited from base `178486f9`. Downward-only baseline: delete each entry as
/// those workflows migrate to Nushell. Any new file or higher count fails closed.
const LEGACY_POSIX_WORKFLOW_MAX_BY_FILE: &[(&str, usize)] = &[
    ("workflows/derive-world-wave1-platform.ncl", 2),
    ("workflows/derive-world-wave5-cairn-governance.ncl", 2),
    (
        "workflows/derive-world-wave10-chaoscontrol-hypervisor.ncl",
        2,
    ),
    ("workflows/derive-world-wave14-silicon-rsi.ncl", 1),
    ("workflows/derive-world-wave15-p2p-builder-pool.ncl", 6),
];

fn scan_dir_for_python_and_posix(
    root: &Path,
    dir: &Path,
    violations: &mut Vec<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("dir entry error in {}: {err}", dir.display()))?;
        let path = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("file_type error for {}: {err}", path.display()))?;
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");

        if file_type.is_dir() {
            if ZERO_PYTHON_POSIX_SKIP_DIRS.contains(&name.as_ref()) {
                continue;
            }
            if name == "__pycache__" {
                violations.push(format!("{rel}: forbidden __pycache__ directory"));
                continue;
            }
            scan_dir_for_python_and_posix(root, &path, violations)?;
            continue;
        }

        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            if ext == "py" || ext == "pyc" {
                violations.push(format!("{rel}: forbidden Python file"));
            } else if ext == "sh" {
                violations.push(format!("{rel}: forbidden POSIX shell .sh file"));
            }
        }

        if file_type.is_symlink() || !file_type.is_file() {
            continue;
        }

        let mut file =
            fs::File::open(&path).map_err(|err| format!("failed to open {rel}: {err}"))?;
        let mut head = [0u8; 256];
        let n = std::io::Read::read(&mut file, &mut head)
            .map_err(|err| format!("failed to read header of {rel}: {err}"))?;
        if has_forbidden_shebang_bytes(head.get(..n).unwrap_or(&[])) {
            violations.push(format!("{rel}:1: forbidden Python/POSIX shebang"));
        }

        if is_python_invocation_checked_path(&rel) || is_posix_invocation_checked_path(&rel) {
            let bytes = fs::read(&path).map_err(|err| format!("failed to read {rel}: {err}"))?;
            if let Ok(text) = std::str::from_utf8(&bytes) {
                let hits = find_forbidden_python_or_posix_invocations(&rel, text);
                let allowed = LEGACY_POSIX_WORKFLOW_MAX_BY_FILE
                    .iter()
                    .find(|(legacy_path, _)| *legacy_path == rel)
                    .map_or(0, |(_, max)| *max);
                if hits.len() > allowed {
                    for (line_no, detail) in hits {
                        violations.push(format!("{rel}:{line_no}: forbidden {detail}"));
                    }
                }
            }
        }
    }
    Ok(())
}

#[test]
fn zero_python_and_zero_posix_ratchet() -> Result<(), String> {
    let root = workspace_root()?;
    let mut violations = Vec::new();
    scan_dir_for_python_and_posix(&root, &root, &mut violations)?;

    for &tool_dir in PORTABLE_CLI_TOOL_DIRS {
        let dir = root.join(tool_dir);
        if !dir.is_dir() {
            continue;
        }
        let mut rs_files = Vec::new();
        collect_rs_files(&dir, &mut rs_files)?;
        for file in rs_files {
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            if is_test_only_source_file(&rel) {
                continue;
            }
            let src =
                fs::read_to_string(&file).map_err(|err| format!("failed to read {rel}: {err}"))?;
            for line_no in find_unix_only_imports(&strip_cfg_test_sections(&src)) {
                violations.push(format!(
                    "{rel}:{line_no}: forbidden std::os::unix import in portable CLI tool"
                ));
            }
        }
    }

    if !violations.is_empty() {
        violations.sort();
        return Err(format!(
            "zero-Python / zero-POSIX repository invariant violated ({} findings):\n{}",
            violations.len(),
            violations.join("\n")
        ));
    }
    Ok(())
}

#[test]
fn negative_zero_python_and_zero_posix_ratchet_rejects_violations() {
    assert!(has_forbidden_shebang_bytes(
        b"#!/usr/bin/env python3\nprint(1)\n"
    ));
    assert!(has_forbidden_shebang_bytes(
        b"#!/usr/bin/python\nprint(1)\n"
    ));
    assert!(has_forbidden_shebang_bytes(b"#!/bin/sh\necho ok\n"));
    assert!(has_forbidden_shebang_bytes(
        b"#!/usr/bin/env bash\necho ok\n"
    ));
    assert!(!has_forbidden_shebang_bytes(
        b"#!/usr/bin/env nu\nprint ok\n"
    ));
    assert!(!has_forbidden_shebang_bytes(
        b"#!/usr/bin/env nushell\nprint ok\n"
    ));
    assert!(!has_forbidden_shebang_bytes(
        b"#!/usr/bin/env -S cargo +nightly -Zscript\nfn main() {}\n"
    ));

    let wf_py_hits = find_forbidden_python_or_posix_invocations(
        "workflows/kiln-gc.ncl",
        "python3 -c 'print(1)'\n",
    );
    assert_eq!(
        wf_py_hits.len(),
        1,
        "expected 1 python hit, got {wf_py_hits:?}"
    );

    let wf_posix_hits = find_forbidden_python_or_posix_invocations(
        "workflows/kiln-gc.ncl",
        "set -euo pipefail\nbash scripts/foo.sh\n",
    );
    assert_eq!(
        wf_posix_hits.len(),
        2,
        "expected 2 POSIX hits, got {wf_posix_hits:?}"
    );

    let flake_hits = find_forbidden_python_or_posix_invocations(
        "flake.nix",
        "nativeBuildInputs = [ pkgs.python3 pkgs.nushell ];\n",
    );
    assert_eq!(
        flake_hits.len(),
        1,
        "expected 1 flake.nix hit, got {flake_hits:?}"
    );

    let unix_hits = find_unix_only_imports(
        "use std::os::unix::fs::PermissionsExt;\n// std::os::unix in comment is ignored\n",
    );
    assert_eq!(unix_hits, vec![1]);

    assert!(is_python_invocation_checked_path("workflows/kiln-gc.ncl"));
    assert!(is_python_invocation_checked_path("flake.nix"));
    assert!(!is_python_invocation_checked_path(
        "checks/structural-corpus/baseline.csv"
    ));
    assert!(!is_python_invocation_checked_path(
        "fixtures/mantle/foreign-realize/SOURCE.md"
    ));
    assert!(is_posix_invocation_checked_path(
        "fixtures/implementation-qualification/scenarios.json"
    ));
    assert!(!is_posix_invocation_checked_path(
        "fixtures/workspace-corpus/corpus.json"
    ));
}

const AMPUTATED_VENDOR_PATHS: &[&str] = &[
    "vendor/ucan/vendor",
    "vendor/detect-coding-agent",
    "vendor/detect-coding-agent.source.json",
    "vendor/cairn-kiln-core",
    "vendor/cairn-kiln-core.source.json",
    "vendor/cairn-verifier",
    "vendor/cairn-verifier.source.json",
];

const FORBIDDEN_ROOT_MANIFEST_VENDOR_TOKENS: &[&str] = &[
    "vendor/cairn-kiln-core",
    "vendor/cairn-verifier",
    "vendor/detect-coding-agent",
    "[patch.\"https://github.com/OnixResearch/kiln.git\"]",
];

fn validate_vendor_amputation_manifests(
    root_cargo_toml: &str,
    cairn_cargo_toml: &str,
    ucan_cargo_toml: &str,
) -> Result<(), String> {
    let mut violations = Vec::new();
    for &token in FORBIDDEN_ROOT_MANIFEST_VENDOR_TOKENS {
        if root_cargo_toml.contains(token) {
            violations.push(format!(
                "Cargo.toml must not contain amputated vendor entry `{token}`"
            ));
        }
    }
    for line in cairn_cargo_toml.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.starts_with("kiln-core") && trimmed.contains("OnixResearch/kiln") {
            violations.push(String::from(
                "vendor/cairn/Cargo.toml must not pin duplicate git kiln-core",
            ));
        }
    }
    if ucan_cargo_toml.contains("vendor/verified-logic") {
        violations.push(String::from(
            "vendor/ucan/Cargo.toml must not reference amputated vendor/verified-logic",
        ));
    }
    if !violations.is_empty() {
        return Err(violations.join("\n"));
    }
    Ok(())
}

// r[verify kiln.build.vendor_amputation]
// r[verify kiln.build.vendor_amputation.scenario]
#[test]
fn amputated_vendor_trees_and_duplicate_kiln_core_patch_absent() -> Result<(), String> {
    let root = workspace_root()?;
    let mut violations = Vec::new();
    for &rel in AMPUTATED_VENDOR_PATHS {
        if root.join(rel).exists() {
            violations.push(format!("amputated vendor path still exists: {rel}"));
        }
    }
    if !root
        .join("vendor/ucan/crates/ucan-verified-logic/Cargo.toml")
        .is_file()
    {
        violations.push(String::from(
            "narrow vendor/ucan/crates/ucan-verified-logic/Cargo.toml is missing",
        ));
    }
    if !violations.is_empty() {
        return Err(violations.join("\n"));
    }

    let root_cargo = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|err| format!("failed to read Cargo.toml: {err}"))?;
    let cairn_cargo = fs::read_to_string(root.join("vendor/cairn/Cargo.toml"))
        .map_err(|err| format!("failed to read vendor/cairn/Cargo.toml: {err}"))?;
    let ucan_cargo = fs::read_to_string(root.join("vendor/ucan/Cargo.toml"))
        .map_err(|err| format!("failed to read vendor/ucan/Cargo.toml: {err}"))?;

    validate_vendor_amputation_manifests(&root_cargo, &cairn_cargo, &ucan_cargo)
}

#[test]
fn negative_vendor_amputation_ratchet_rejects_resurrected_vendor_or_patch() {
    let clean_root = "[workspace]\nmembers = []\n";
    let clean_cairn =
        "[workspace.dependencies]\nkiln-ci-core = { path = \"../../crates/kiln-ci-core\" }\n";
    let clean_ucan = "[dependencies]\nverified-logic = { package = \"ucan-verified-logic\", path = \"crates/ucan-verified-logic\" }\n";
    assert!(validate_vendor_amputation_manifests(clean_root, clean_cairn, clean_ucan).is_ok());

    let bad_patch = "[patch.\"https://github.com/OnixResearch/kiln.git\"]\nkiln-core = { path = \"vendor/cairn-kiln-core/crates/kiln-core\" }\n";
    assert!(validate_vendor_amputation_manifests(bad_patch, clean_cairn, clean_ucan).is_err());

    let bad_verifier = "[workspace]\nexclude = [\"vendor/cairn-verifier\"]\n";
    assert!(validate_vendor_amputation_manifests(bad_verifier, clean_cairn, clean_ucan).is_err());

    let bad_detect =
        "[patch.crates-io]\ndetect-coding-agent = { path = \"vendor/detect-coding-agent\" }\n";
    assert!(validate_vendor_amputation_manifests(bad_detect, clean_cairn, clean_ucan).is_err());

    let bad_cairn =
        "kiln-core = { git = \"https://github.com/OnixResearch/kiln.git\", rev = \"5d99f4e9\" }\n";
    assert!(validate_vendor_amputation_manifests(clean_root, bad_cairn, clean_ucan).is_err());

    let bad_ucan = "verified-logic = { path = \"vendor/verified-logic\" }\n";
    assert!(validate_vendor_amputation_manifests(clean_root, clean_cairn, bad_ucan).is_err());
}

fn validate_no_workspace_crate_depends_on_kiln_core_facade(
    crate_manifests: &[(&str, &str)],
) -> Result<(), String> {
    let mut violations = Vec::new();
    for &(crate_dir, cargo_toml) in crate_manifests {
        if crate_dir == "kiln-core" {
            continue;
        }
        for line in cargo_toml.lines() {
            let trimmed = line.split('#').next().unwrap_or("").trim();
            let is_kiln_core_dep = trimmed.starts_with("kiln-core ")
                || trimmed.starts_with("kiln-core=")
                || trimmed.starts_with("kiln-core.")
                || trimmed.starts_with("onix-kiln-core ")
                || trimmed.starts_with("onix-kiln-core=")
                || trimmed.starts_with("onix-kiln-core.");
            if is_kiln_core_dep {
                violations.push(format!(
                    "crates/{crate_dir}/Cargo.toml must depend on narrow split cores, not kiln-core facade: {trimmed}"
                ));
            }
        }
    }
    if !violations.is_empty() {
        return Err(violations.join("\n"));
    }
    Ok(())
}

// r[verify kiln.arch.split_core_migration]
// r[verify kiln.arch.split_core_migration.scenario]
#[test]
fn zero_workspace_crates_depend_on_onix_kiln_core_facade() -> Result<(), String> {
    let root = workspace_root()?;
    let crates_dir = root.join("crates");
    let mut owned_manifests = Vec::new();
    let entries =
        fs::read_dir(&crates_dir).map_err(|err| format!("failed to read crates/: {err}"))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("failed to read crates/ entry: {err}"))?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let manifest_path = path.join("Cargo.toml");
        if !manifest_path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let body = fs::read_to_string(&manifest_path)
            .map_err(|err| format!("failed to read {}: {err}", manifest_path.display()))?;
        owned_manifests.push((name, body));
    }
    let borrowed: Vec<(&str, &str)> = owned_manifests
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_str()))
        .collect();
    validate_no_workspace_crate_depends_on_kiln_core_facade(&borrowed)
}

#[test]
fn negative_split_core_ratchet_rejects_onix_kiln_core_dependency() {
    let clean = &[
        ("kiln-core", "name = \"onix-kiln-core\"\n"),
        (
            "kiln-adapter-herdr",
            "[dependencies]\nkiln-types = { workspace = true }\n",
        ),
    ];
    assert!(validate_no_workspace_crate_depends_on_kiln_core_facade(clean).is_ok());

    let bad = &[(
        "kiln-adapter-herdr",
        "[dependencies]\nkiln-core = { workspace = true }\n",
    )];
    assert!(validate_no_workspace_crate_depends_on_kiln_core_facade(bad).is_err());
}

// r[verify kiln.build.modular_flake_cache]
// r[verify kiln.build.modular_flake_cache.scenario]
#[test]
fn modular_flake_uses_nix_modules_and_shared_cargo_artifacts() -> Result<(), String> {
    let root = workspace_root()?;
    let flake = fs::read_to_string(root.join("flake.nix"))
        .map_err(|err| format!("failed to read flake.nix: {err}"))?;
    let rust_artifacts = fs::read_to_string(root.join("nix/rust-artifacts.nix"))
        .map_err(|err| format!("failed to read nix/rust-artifacts.nix: {err}"))?;
    let packages_nix = fs::read_to_string(root.join("nix/packages.nix"))
        .map_err(|err| format!("failed to read nix/packages.nix: {err}"))?;
    let checks_nix = fs::read_to_string(root.join("nix/checks.nix"))
        .map_err(|err| format!("failed to read nix/checks.nix: {err}"))?;
    let flake_lines = flake.lines().count();
    if flake_lines > 400 {
        return Err(format!(
            "flake.nix must stay modularized (<= 400 lines), found {flake_lines}"
        ));
    }
    for required_module in [
        "nix/rust-artifacts.nix",
        "nix/packages.nix",
        "nix/checks.nix",
        "nix/lattice-workflows.nix",
        "nix/mantlepkgs.nix",
    ] {
        if !root.join(required_module).is_file() {
            return Err(format!(
                "missing required modular Nix file: {required_module}"
            ));
        }
        if !flake.contains(required_module) {
            return Err(format!(
                "flake.nix must import modular Nix file: {required_module}"
            ));
        }
    }
    if !rust_artifacts.contains("kiln-cargo-artifacts") {
        return Err(String::from(
            "nix/rust-artifacts.nix must define shared kiln-cargo-artifacts derivation",
        ));
    }
    if !packages_nix.contains("cargoArtifacts") || !checks_nix.contains("buildWorkspacePackage") {
        return Err(String::from(
            "nix/packages.nix and nix/checks.nix must both wire builds through shared cargoArtifacts",
        ));
    }
    // Live Nix evaluation proof when running outside a stripped Nix build sandbox.
    if let Ok(probe) = std::process::Command::new("nix").arg("--version").output()
        && probe.status.success()
    {
        let eval_drv = |attr: &str| -> Result<String, String> {
            let out = std::process::Command::new("nix")
                .current_dir(&root)
                .args(["eval", "--option", "builders", "", "--raw", attr])
                .output()
                .map_err(|err| format!("nix eval {attr} failed to start: {err}"))?;
            if !out.status.success() {
                return Err(format!(
                    "nix eval {attr} exited non-zero: {}",
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        };
        let base_drv = eval_drv(".#packages.x86_64-linux.cargo-artifacts.drvPath")?;
        if !base_drv.ends_with("-kiln-cargo-artifacts-0.1.0.drv") {
            return Err(format!("unexpected cargo-artifacts drvPath: {base_drv}"));
        }
        for attr in [
            ".#packages.x86_64-linux.kiln-fleet.cargoArtifacts.drvPath",
            ".#packages.x86_64-linux.web-service.cargoArtifacts.drvPath",
            ".#checks.x86_64-linux.tests.cargoArtifacts.drvPath",
        ] {
            let shared_drv = eval_drv(attr)?;
            if shared_drv != base_drv {
                return Err(format!(
                    "{attr} resolved to {shared_drv} instead of shared {base_drv}"
                ));
            }
        }
    }
    Ok(())
}

fn validate_mantlepkgs_lock_alignment(
    lock_json: &str,
    flake_lock_json: &str,
    core_manifest: &str,
    dev_manifest: &str,
) -> Result<(), String> {
    if !lock_json.contains("\"schema\": \"kiln.mantlepkgs-catalog-lock.v1\"") {
        return Err(String::from(
            "mantlepkgs/kiln-catalog.lock.json missing expected schema",
        ));
    }
    if !lock_json.contains("\"target_store_prefix\": \"/mantle/store\"") {
        return Err(String::from(
            "mantlepkgs/kiln-catalog.lock.json must target /mantle/store",
        ));
    }
    if lock_json.contains("\"target_store_prefix\": \"/nix/store\"") {
        return Err(String::from(
            "mantlepkgs/kiln-catalog.lock.json must not target /nix/store",
        ));
    }
    // Extract locked nixpkgs rev from lock JSON and verify alignment across flake.lock and manifests.
    let marker = "\"nixpkgs_revision\": \"";
    let start = lock_json
        .find(marker)
        .ok_or_else(|| String::from("mantlepkgs lock missing nixpkgs_revision"))?;
    let rest = lock_json
        .get(start.saturating_add(marker.len())..)
        .ok_or_else(|| String::from("mantlepkgs lock nixpkgs_revision truncated"))?;
    let end = rest
        .find('"')
        .ok_or_else(|| String::from("mantlepkgs lock nixpkgs_revision unterminated"))?;
    let rev = rest
        .get(..end)
        .ok_or_else(|| String::from("mantlepkgs lock nixpkgs_revision slice failed"))?;
    if !kiln_types::is_lowercase_commit_hex(rev) {
        return Err(format!(
            "invalid nixpkgs_revision in mantlepkgs lock: {rev}"
        ));
    }
    let expected_flake_rev = format!("\"rev\": \"{rev}\"");
    if !flake_lock_json.contains(&expected_flake_rev) {
        return Err(format!(
            "mantlepkgs lock nixpkgs_revision {rev} does not match flake.lock"
        ));
    }
    let expected_manifest_rev = format!("locked_revision = \"{rev}\"");
    if !core_manifest.contains(&expected_manifest_rev)
        || !dev_manifest.contains(&expected_manifest_rev)
    {
        return Err(format!(
            "mantlepkgs manifests drifted from nixpkgs_revision {rev}"
        ));
    }
    Ok(())
}

#[test]
fn mantlepkgs_catalog_lock_tracks_flake_lock_and_targets_mantle_store() -> Result<(), String> {
    let root = workspace_root()?;
    let lock_json = fs::read_to_string(root.join("mantlepkgs/kiln-catalog.lock.json"))
        .map_err(|err| format!("failed to read mantlepkgs/kiln-catalog.lock.json: {err}"))?;
    let flake_lock_json = fs::read_to_string(root.join("flake.lock"))
        .map_err(|err| format!("failed to read flake.lock: {err}"))?;
    let core_manifest = fs::read_to_string(root.join("mantlepkgs/kiln-core.manifest.ncl"))
        .map_err(|err| format!("failed to read mantlepkgs/kiln-core.manifest.ncl: {err}"))?;
    let dev_manifest = fs::read_to_string(root.join("mantlepkgs/kiln-dev.manifest.ncl"))
        .map_err(|err| format!("failed to read mantlepkgs/kiln-dev.manifest.ncl: {err}"))?;
    validate_mantlepkgs_lock_alignment(&lock_json, &flake_lock_json, &core_manifest, &dev_manifest)
}

#[test]
fn negative_mantlepkgs_lock_ratchet_rejects_drift_and_nix_store() {
    let rev = "2fbfb1d73d239d2402a8fe03963e37aab15abe8b";
    let good_lock = format!(
        "{{\"schema\": \"kiln.mantlepkgs-catalog-lock.v1\", \"target_store_prefix\": \"/mantle/store\", \"nixpkgs_revision\": \"{rev}\"}}"
    );
    let good_flake = format!("{{\"rev\": \"{rev}\"}}");
    let good_manifest = format!("let locked_revision = \"{rev}\" in {{}}");
    assert!(
        validate_mantlepkgs_lock_alignment(&good_lock, &good_flake, &good_manifest, &good_manifest)
            .is_ok()
    );

    let bad_prefix = good_lock.replace("/mantle/store", "/nix/store");
    assert!(
        validate_mantlepkgs_lock_alignment(
            &bad_prefix,
            &good_flake,
            &good_manifest,
            &good_manifest
        )
        .is_err()
    );

    let drifted_flake = "{\"rev\": \"0000000000000000000000000000000000000000\"}";
    assert!(
        validate_mantlepkgs_lock_alignment(
            &good_lock,
            drifted_flake,
            &good_manifest,
            &good_manifest
        )
        .is_err()
    );
}

const RAW_NIX_STORE_ADMISSION_PATTERNS: &[&str] =
    &[".starts_with(\"/nix/store", ".strip_prefix(\"/nix/store"];

const COLLAPSED_STORE_WAIST_CRATE_DIRS: &[&str] = &[
    "crates/kiln-hosted",
    "crates/kiln-microvm",
    "crates/kiln-implementer",
    "crates/kiln-adapter-lattice",
    "crates/kiln-ci-core",
    "crates/kiln-cairn-service",
    "crates/kiln-adapter-cairn",
    "crates/kiln-adapter-patchgate",
    "crates/kiln-cli",
];

/// Scoped pure-Nix adapters and explicit `FORBIDDEN_NIX_STORE_PREFIX` guards
/// permitted to reference raw `/nix/store` prefix checks. Every other
/// production crate — including all [`COLLAPSED_STORE_WAIST_CRATE_DIRS`] — is
/// ratcheted to exact count `0` and must route through
/// `onix_fleet_wire_core::store_path`.
const SCOPED_RAW_NIX_STORE_FILES: &[&str] = &[
    "crates/kiln-adapter-mantle/src/mantlepkgs.rs",
    "crates/kiln-adapter-nix-eval/src/onix.rs",
    "crates/kiln-adapter-nix-eval/src/runtime.rs",
    "crates/kiln-adapter-nix-eval/src/wire.rs",
    "crates/kiln-onixos-pilot/src/main.rs",
    "crates/kiln-onixos-pilot/src/mantlepkgs_catalog.rs",
    "crates/kiln-review-service/src/preview/nix.rs",
];

fn is_non_test_production_rs_path(rel_path: &str) -> bool {
    let file_name = Path::new(rel_path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    !rel_path.contains("/tests/") && file_name != "tests.rs" && !file_name.ends_with("_tests.rs")
}

fn find_raw_nix_store_admission_in_source(source: &str) -> Vec<(usize, &'static str)> {
    let prod = strip_cfg_test_sections(source);
    let mut hits = Vec::new();
    for (idx, line) in prod.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        for &pattern in RAW_NIX_STORE_ADMISSION_PATTERNS {
            if line.contains(pattern) {
                hits.push((idx.saturating_add(1), pattern));
            }
        }
    }
    hits
}

#[test]
fn production_crates_funnel_store_path_checks_through_canonical_waist() -> Result<(), String> {
    let root = workspace_root()?;
    let scoped: BTreeSet<&str> = SCOPED_RAW_NIX_STORE_FILES.iter().copied().collect();

    for &crate_dir in COLLAPSED_STORE_WAIST_CRATE_DIRS {
        let src_dir = root.join(crate_dir).join("src");
        if !src_dir.is_dir() {
            return Err(format!(
                "collapsed store-waist crate src directory missing: {crate_dir}/src"
            ));
        }
        let prefix = format!("{crate_dir}/");
        for &allowed in SCOPED_RAW_NIX_STORE_FILES {
            if allowed.starts_with(&prefix) {
                return Err(format!(
                    "collapsed crate {crate_dir} must not appear in SCOPED_RAW_NIX_STORE_FILES ({allowed})"
                ));
            }
        }
    }

    let crates_root = root.join("crates");
    let entries = fs::read_dir(&crates_root)
        .map_err(|err| format!("failed to read {}: {err}", crates_root.display()))?;
    let mut violations = Vec::new();
    let mut observed_scoped_hits = BTreeSet::new();

    for entry in entries {
        let entry = entry.map_err(|err| format!("dir entry error in crates/: {err}"))?;
        let src_dir = entry.path().join("src");
        if !src_dir.is_dir() {
            continue;
        }
        let mut rs_files = Vec::new();
        collect_rs_files(&src_dir, &mut rs_files)?;
        for file in rs_files {
            let rel = file
                .strip_prefix(&root)
                .map_err(|err| format!("strip_prefix failed for {}: {err}", file.display()))?
                .to_string_lossy()
                .replace('\\', "/");
            if !is_non_test_production_rs_path(&rel) {
                continue;
            }
            let content =
                fs::read_to_string(&file).map_err(|err| format!("failed to read {rel}: {err}"))?;
            let hits = find_raw_nix_store_admission_in_source(&content);
            if hits.is_empty() {
                continue;
            }
            if scoped.contains(rel.as_str()) {
                observed_scoped_hits.insert(rel);
                continue;
            }
            for (line_no, pattern) in hits {
                violations.push(format!(
                    "{rel}:{line_no}: raw `{pattern}` bypasses onix_fleet_wire_core::store_path narrow waist"
                ));
            }
        }
    }

    for &allowed in SCOPED_RAW_NIX_STORE_FILES {
        if !observed_scoped_hits.contains(allowed) {
            violations.push(format!(
                "stale SCOPED_RAW_NIX_STORE_FILES entry (tighten allowlist): {allowed}"
            ));
        }
    }

    if !violations.is_empty() {
        return Err(format!(
            "store-path narrow waist ratchet violations ({}):\n{}",
            violations.len(),
            violations.join("\n")
        ));
    }
    Ok(())
}

#[test]
fn negative_store_waist_ratchet_rejects_raw_nix_store_checks() {
    let clean = r#"
use onix_fleet_wire_core::store_path::{
    is_canonical_store_path_or_subpath, is_canonical_store_root_or_subpath,
    strip_canonical_store_prefix,
};
// path.starts_with("/nix/store") in comment is ignored
fn admit(p: &str) -> bool {
    is_canonical_store_path_or_subpath(p)
        && !is_canonical_store_root_or_subpath("/var/lib/work")
        && strip_canonical_store_prefix(p).is_some()
}
#[cfg(test)]
mod tests {
    #[test]
    fn mock() {
        assert!("/nix/store/abc".starts_with("/nix/store/"));
        assert!("/nix/store/abc".strip_prefix("/nix/store/").is_some());
    }
}
"#;
    assert!(
        find_raw_nix_store_admission_in_source(clean).is_empty(),
        "clean narrow-waist code and #[cfg(test)] must pass"
    );

    let bad_starts_with_root =
        "fn f(p: &std::path::Path) -> bool { p.starts_with(\"/nix/store\") }\n";
    assert_eq!(
        find_raw_nix_store_admission_in_source(bad_starts_with_root),
        vec![(1, ".starts_with(\"/nix/store")]
    );

    let bad_starts_with_prefix = "fn f(p: &str) -> bool { p.starts_with(\"/nix/store/\") }\n";
    assert_eq!(
        find_raw_nix_store_admission_in_source(bad_starts_with_prefix),
        vec![(1, ".starts_with(\"/nix/store")]
    );

    let bad_strip_prefix = "fn f(p: &str) -> Option<&str> { p.strip_prefix(\"/nix/store/\") }\n";
    assert_eq!(
        find_raw_nix_store_admission_in_source(bad_strip_prefix),
        vec![(1, ".strip_prefix(\"/nix/store")]
    );
}

const REQUIRED_DETERMINISM_CLIPPY_BANS: &[&str] = &[
    "std::collections::HashMap",
    "std::collections::HashSet",
    "std::time::SystemTime::now",
    "std::time::Instant::now",
    "std::fs::read_dir",
];

fn validate_determinism_clippy_toml(crate_dir: &str, clippy_toml: &str) -> Result<(), String> {
    let active_body: String = clippy_toml
        .lines()
        .map(|line| line.split('#').next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    let missing: Vec<&str> = REQUIRED_DETERMINISM_CLIPPY_BANS
        .iter()
        .copied()
        .filter(|&banned| !active_body.contains(&format!("\"{banned}\"")))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{crate_dir}/clippy.toml is missing required determinism bans: {}",
            missing.join(", ")
        ));
    }
    Ok(())
}

fn validate_dylint_core_source_scopes(
    dylint_toml: &str,
    required_core_dirs: &[&str],
) -> Result<(), String> {
    let scopes = parse_toml_string_array(dylint_toml, "octet", "core_source_scopes")
        .map_err(|_| String::from("dylint.toml must declare [octet] core_source_scopes = [...]"))?;
    let scope_set: BTreeSet<&str> = scopes.iter().map(String::as_str).collect();
    let missing: Vec<&str> = required_core_dirs
        .iter()
        .copied()
        .filter(|crate_dir| !scope_set.contains(crate_dir))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "dylint.toml [octet] core_source_scopes is missing PURE_CORE_CRATE_DIRS entries: {}",
            missing.join(", ")
        ));
    }
    Ok(())
}

#[test]
fn pure_core_crates_have_determinism_clippy_toml_and_dylint_scopes() -> Result<(), String> {
    let root = workspace_root()?;
    for &crate_dir in PURE_CORE_CRATE_DIRS
        .iter()
        .chain(["crates/kiln-codec"].iter())
    {
        let clippy_path = root.join(crate_dir).join("clippy.toml");
        let clippy_toml = fs::read_to_string(&clippy_path).map_err(|err| {
            format!(
                "missing determinism ratchet {}: {err}",
                clippy_path.display()
            )
        })?;
        validate_determinism_clippy_toml(crate_dir, &clippy_toml)?;
    }

    let dylint_toml = fs::read_to_string(root.join("dylint.toml"))
        .map_err(|err| format!("failed to read root dylint.toml: {err}"))?;
    validate_dylint_core_source_scopes(&dylint_toml, PURE_CORE_CRATE_DIRS)
}

#[test]
fn negative_pure_core_determinism_clippy_and_dylint_scopes_fail_closed() -> Result<(), String> {
    let root = workspace_root()?;
    let sample_clippy = fs::read_to_string(root.join("crates/kiln-fleet-core/clippy.toml"))
        .map_err(|err| format!("failed to read sample clippy.toml: {err}"))?;
    validate_determinism_clippy_toml("crates/kiln-fleet-core", &sample_clippy)?;

    for &banned in REQUIRED_DETERMINISM_CLIPPY_BANS {
        let needle = format!("\"{banned}\"");
        let weakened = sample_clippy.replace(&needle, "\"std::collections::BTreeMap\"");
        let err = validate_determinism_clippy_toml("crates/kiln-fleet-core", &weakened)
            .err()
            .unwrap_or_default();
        assert!(
            err.contains(banned),
            "removing `{banned}` from clippy.toml must fail closed, got `{err}`"
        );
    }

    let dylint_toml = fs::read_to_string(root.join("dylint.toml"))
        .map_err(|err| format!("failed to read dylint.toml: {err}"))?;
    validate_dylint_core_source_scopes(&dylint_toml, PURE_CORE_CRATE_DIRS)?;

    assert!(
        validate_dylint_core_source_scopes("[octet]\n", PURE_CORE_CRATE_DIRS).is_err(),
        "missing core_source_scopes in dylint.toml must fail closed"
    );
    for &crate_dir in PURE_CORE_CRATE_DIRS {
        let needle = format!("\"{crate_dir}\"");
        let narrowed = dylint_toml.replace(&needle, "\"crates/other-crate\"");
        let err = validate_dylint_core_source_scopes(&narrowed, PURE_CORE_CRATE_DIRS)
            .err()
            .unwrap_or_default();
        assert!(
            err.contains(crate_dir),
            "removing `{crate_dir}` from dylint.toml core_source_scopes must fail closed, got `{err}`"
        );
    }
    Ok(())
}
