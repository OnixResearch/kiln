//! Armor and behavior tests for `kiln disk-gc`.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
const HOURS: u64 = SECS_PER_HOUR;

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new(prefix: &str) -> Result<Self, String> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "kiln-disk-gc-test-{prefix}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).map_err(|e| format!("create test dir: {e}"))?;
        Ok(Self { path })
    }

    fn mkdir_with_file(&self, name: &str) -> Result<PathBuf, String> {
        let dir = self.path.join(name);
        fs::create_dir_all(dir.join("debug")).map_err(|e| e.to_string())?;
        fs::write(dir.join("debug").join("artifact.rlib"), b"0123456789")
            .map_err(|e| e.to_string())?;
        Ok(dir)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[allow(
    deprecated,
    reason = "std has no portable symlink constructor; test-only"
)]
fn symlink_dir(target: &Path, link: &Path) -> Result<(), String> {
    fs::soft_link(target, link).map_err(|e| format!("symlink: {e}"))
}

fn tmp_root(dir: &TestDir) -> Result<AllowedRoot, String> {
    AllowedRoot::new(&dir.path, TMP_SAFE_PATTERNS, 24 * HOURS).map_err(|e| e.to_string())
}

fn hours_from_now(hours: u64) -> SystemTime {
    SystemTime::now() + Duration::from_secs(hours * HOURS)
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn glob_matches_prefix_suffix_and_middle_wildcards() {
    assert!(glob_match("octet-w*", "octet-w12"));
    assert!(glob_match("octet-w*", "octet-w"));
    assert!(!glob_match("octet-w*", "octet-x1"));
    assert!(glob_match("*.rlib", "libfoo-abc.rlib"));
    assert!(!glob_match("*.rlib", "libfoo-abc.rmeta"));
    assert!(glob_match("a*b*c", "aXXbYYc"));
    assert!(!glob_match("kiln-qual*", "x-kiln-qual"));
}

#[test]
fn every_allowlisted_pattern_has_a_literal_anchor() {
    let all = TMP_SAFE_PATTERNS
        .iter()
        .chain(CARGO_TARGET_SAFE_PATTERNS)
        .chain(DEPS_SAFE_PATTERNS);
    for pattern in all {
        assert!(
            pattern.chars().any(|c| c != '*'),
            "pattern {pattern:?} would match everything"
        );
        assert!(!glob_match(pattern, "debug"), "{pattern} matches debug");
        assert!(!glob_match(pattern, "release"), "{pattern} matches release");
    }
}

#[test]
fn root_rejects_filesystem_root_and_low_min_age() {
    assert_eq!(
        AllowedRoot::new(Path::new("/"), TMP_SAFE_PATTERNS, 24 * HOURS).err(),
        Some(GcRefusal::RootIsFilesystemRoot)
    );
    let dir = TestDir::new("low-age").unwrap_or_else(|_| TestDir {
        path: PathBuf::from("/tmp"),
    });
    let dir = dir.path.as_path();
    assert_eq!(
        AllowedRoot::new(dir, TMP_SAFE_PATTERNS, 0).err(),
        Some(GcRefusal::MinAgeTooLow)
    );
}

#[test]
fn rejects_the_root_itself() -> Result<(), String> {
    let dir = TestDir::new("root-self")?;
    let root = tmp_root(&dir)?;
    let result = ValidatedGcTarget::validate(&root, &dir.path, hours_from_now(1000));
    assert_eq!(result.err(), Some(GcRefusal::RootItself));
    let dotdot = dir.path.join("cargo-target-a").join("..");
    fs::create_dir_all(dir.path.join("cargo-target-a")).map_err(|e| e.to_string())?;
    let result = ValidatedGcTarget::validate(&root, &dotdot, hours_from_now(1000));
    assert_eq!(result.err(), Some(GcRefusal::RootItself));
    Ok(())
}

#[test]
fn rejects_symlink_escape_and_preserves_outside_data() -> Result<(), String> {
    let outside = TestDir::new("outside")?;
    let victim = outside.mkdir_with_file("cargo-target-victim")?;
    let dir = TestDir::new("symlink")?;
    let link = dir.path.join("cargo-target-link");
    symlink_dir(&victim, &link)?;
    let root = tmp_root(&dir)?;
    let far = hours_from_now(1000);

    assert_eq!(
        ValidatedGcTarget::validate(&root, &link, far).err(),
        Some(GcRefusal::Symlink)
    );
    // A real child reached through a symlinked parent resolves outside the root.
    let linked_parent = dir.path.join("cargo-target-link").join("debug");
    assert!(matches!(
        ValidatedGcTarget::validate(&root, &linked_parent, far).err(),
        Some(GcRefusal::OutsideRoot)
    ));

    let cfg = DiskGcConfig {
        apply: true,
        json: false,
        tmp_roots: vec![dir.path.clone()],
        cargo_target_roots: vec![dir.path.join("absent")],
        tmp_max_age_hours: 24,
        cargo_target_max_age_hours: 72,
        prune_debug_deps: false,
        min_free_gib: 0,
        worktree_gc: false,
    };
    let report = run_gc(&cfg, far);
    assert_eq!(report.totals.deleted, 0);
    assert_eq!(report.totals.skipped, 1);
    assert!(victim.join("debug").join("artifact.rlib").exists());
    assert!(link.exists());
    Ok(())
}

#[test]
fn rejects_unlisted_names_and_nested_paths() -> Result<(), String> {
    let dir = TestDir::new("pattern")?;
    let root = tmp_root(&dir)?;
    let far = hours_from_now(1000);
    let unlisted = dir.mkdir_with_file("important-data")?;
    assert_eq!(
        ValidatedGcTarget::validate(&root, &unlisted, far).err(),
        Some(GcRefusal::PatternMismatch)
    );
    let parent = dir.mkdir_with_file("cargo-target-a")?;
    assert_eq!(
        ValidatedGcTarget::validate(&root, &parent.join("debug"), far).err(),
        Some(GcRefusal::NotDirectChild)
    );
    Ok(())
}

#[test]
fn protects_fresh_entries() -> Result<(), String> {
    let dir = TestDir::new("fresh")?;
    let root = tmp_root(&dir)?;
    let fresh = dir.mkdir_with_file("kiln-octet-fresh")?;
    let refusal = ValidatedGcTarget::validate(&root, &fresh, SystemTime::now()).err();
    assert!(
        matches!(refusal, Some(GcRefusal::TooYoung { .. })),
        "{refusal:?}"
    );
    let just_under = ValidatedGcTarget::validate(&root, &fresh, hours_from_now(23)).err();
    assert!(matches!(just_under, Some(GcRefusal::TooYoung { .. })));
    let old_enough = ValidatedGcTarget::validate(&root, &fresh, hours_from_now(25));
    assert!(old_enough.is_ok());
    Ok(())
}

#[test]
fn dry_run_does_not_mutate_and_apply_removes_only_stale_matches() -> Result<(), String> {
    let dir = TestDir::new("apply")?;
    let stale = dir.mkdir_with_file("kiln-octet-stale")?;
    let keep = dir.mkdir_with_file("keep-me")?;
    let cfg = |apply| DiskGcConfig {
        apply,
        json: false,
        tmp_roots: vec![dir.path.clone()],
        cargo_target_roots: vec![dir.path.join("absent")],
        tmp_max_age_hours: 24,
        cargo_target_max_age_hours: 72,
        prune_debug_deps: false,
        min_free_gib: 0,
        worktree_gc: false,
    };
    let future = hours_from_now(48);

    let dry = run_gc(&cfg(false), future);
    assert_eq!(dry.mode, "dry-run");
    assert_eq!(dry.totals.candidates, 1);
    assert_eq!(dry.totals.deleted, 0);
    assert!(dry.totals.candidate_bytes >= 10);
    assert!(stale.exists(), "dry-run must not delete");

    // Entries are fresh at the real clock: --apply refuses them.
    let fresh = run_gc(&cfg(true), SystemTime::now());
    assert_eq!(fresh.totals.deleted, 0);
    assert!(stale.exists());

    let applied = run_gc(&cfg(true), future);
    assert_eq!(applied.mode, "apply");
    assert_eq!(applied.totals.deleted, 1);
    assert_eq!(applied.totals.failed, 0);
    assert!(applied.totals.freed_bytes >= 10);
    assert!(!stale.exists(), "stale scratch target must be removed");
    assert!(keep.exists(), "non-allowlisted dir must survive");
    Ok(())
}

#[test]
fn cargo_target_gc_never_touches_debug_or_release_without_flag() -> Result<(), String> {
    let dir = TestDir::new("cargo")?;
    let parity = dir.mkdir_with_file("parity-old")?;
    let debug = dir.mkdir_with_file("debug")?;
    let release = dir.mkdir_with_file("release")?;
    let deps = dir.path.join("debug").join("deps");
    fs::create_dir_all(&deps).map_err(|e| e.to_string())?;
    fs::write(deps.join("libx-1.rlib"), b"x").map_err(|e| e.to_string())?;
    fs::write(deps.join("keep.txt"), b"x").map_err(|e| e.to_string())?;
    let cfg = |prune| DiskGcConfig {
        apply: true,
        json: false,
        tmp_roots: vec![dir.path.join("absent")],
        cargo_target_roots: vec![dir.path.clone()],
        tmp_max_age_hours: 24,
        cargo_target_max_age_hours: 72,
        prune_debug_deps: prune,
        min_free_gib: 0,
        worktree_gc: false,
    };
    let future = hours_from_now(200);

    let report = run_gc(&cfg(false), future);
    assert_eq!(report.totals.deleted, 1);
    assert!(!parity.exists());
    assert!(debug.exists() && release.exists());
    assert!(deps.join("libx-1.rlib").exists());

    let report = run_gc(&cfg(true), future);
    assert_eq!(report.totals.deleted, 1, "{report:?}");
    assert!(!deps.join("libx-1.rlib").exists());
    assert!(deps.join("keep.txt").exists(), "non-artifact files survive");
    assert!(debug.exists() && release.exists());
    Ok(())
}

#[test]
fn newest_file_inside_tree_keeps_old_directory_alive() -> Result<(), String> {
    let dir = TestDir::new("newest")?;
    let root = tmp_root(&dir)?;
    let active = dir.mkdir_with_file("cargo-target-active")?;
    let fresh = active.join("debug").join("fresh.o");
    fs::write(&fresh, b"x").map_err(|e| e.to_string())?;
    // Backdate everything except `fresh.o`: the newest descendant decides.
    let old = SystemTime::now() - Duration::from_secs(48 * HOURS);
    for path in [
        active.join("debug").join("artifact.rlib"),
        active.join("debug"),
        active.clone(),
    ] {
        fs::File::open(&path)
            .and_then(|f| f.set_modified(old))
            .map_err(|e| format!("backdate {}: {e}", path.display()))?;
    }
    let refusal = ValidatedGcTarget::validate(&root, &active, SystemTime::now()).err();
    assert!(
        matches!(refusal, Some(GcRefusal::TooYoung { .. })),
        "{refusal:?}"
    );
    fs::remove_file(&fresh).map_err(|e| e.to_string())?;
    fs::File::open(active.join("debug"))
        .and_then(|f| f.set_modified(old))
        .map_err(|e| e.to_string())?;
    let target = ValidatedGcTarget::validate(&root, &active, SystemTime::now())
        .map_err(|e| e.to_string())?;
    assert!(target.age_secs() >= 47 * HOURS);
    assert_eq!(target.path(), active.as_path());
    Ok(())
}

#[test]
fn delete_refuses_a_target_swapped_for_a_symlink() -> Result<(), String> {
    let outside = TestDir::new("swap-outside")?;
    let victim = outside.mkdir_with_file("precious")?;
    let dir = TestDir::new("swap")?;
    let root = tmp_root(&dir)?;
    let stale = dir.mkdir_with_file("cargo-target-swap")?;
    let target = ValidatedGcTarget::validate(&root, &stale, hours_from_now(100))
        .map_err(|e| e.to_string())?;
    fs::remove_dir_all(&stale).map_err(|e| e.to_string())?;
    symlink_dir(&victim, &stale)?;
    assert_eq!(target.delete().err(), Some(GcRefusal::Symlink));
    assert!(victim.join("debug").join("artifact.rlib").exists());
    Ok(())
}

#[test]
fn pressure_lowers_threshold_but_not_below_one_hour() -> Result<(), String> {
    let dir = TestDir::new("pressure")?;
    let cfg = DiskGcConfig {
        apply: false,
        json: false,
        tmp_roots: vec![dir.path.clone()],
        cargo_target_roots: vec![dir.path.join("absent")],
        tmp_max_age_hours: 24,
        cargo_target_max_age_hours: 72,
        prune_debug_deps: false,
        // No filesystem has this much free space, so pressure always triggers.
        min_free_gib: u64::MAX / BYTES_PER_GIB,
        worktree_gc: false,
    };
    let report = run_gc(&cfg, SystemTime::now());
    let root = report.roots.first().ok_or("missing root report")?;
    assert!(root.pressure);
    assert_eq!(root.min_age_secs, PRESSURE_MIN_AGE_SECS);
    assert!(root.free_bytes.is_some());
    Ok(())
}

#[test]
fn parse_args_defaults_and_validation() -> Result<(), String> {
    let ParsedArgs::Run(cfg) = parse_args(&[])? else {
        return Err(String::from("expected run"));
    };
    assert!(!cfg.apply && !cfg.json);
    assert_eq!(cfg.tmp_max_age_hours, 24);
    assert_eq!(cfg.cargo_target_max_age_hours, 72);
    assert_eq!(cfg.tmp_roots, vec![PathBuf::from("/tmp")]);

    assert!(parse_args(&args(&["--max-age-hours", "0"])).is_err());
    assert!(parse_args(&args(&["--max-age-hours"])).is_err());
    assert!(parse_args(&args(&["--rm-rf"])).is_err());
    assert!(matches!(parse_args(&args(&["--help"]))?, ParsedArgs::Help));
    Ok(())
}

#[test]
fn no_default_cargo_roots_scans_zero_cargo_roots_even_with_home_set() -> Result<(), String> {
    // Baseline: with HOME set, the default fallback yields exactly one cargo root.
    let home_set = std::env::var_os("HOME").is_some();
    let ParsedArgs::Run(default_cfg) = parse_args(&[])? else {
        return Err(String::from("expected run"));
    };
    if home_set {
        assert_eq!(default_cfg.cargo_target_roots.len(), 1);
    }
    let ParsedArgs::Run(cfg) = parse_args(&args(&["--no-default-cargo-roots"]))? else {
        return Err(String::from("expected run"));
    };
    assert!(cfg.cargo_target_roots.is_empty());
    assert_eq!(cfg.tmp_roots, vec![PathBuf::from("/tmp")]);
    assert!(
        build_specs(&cfg)
            .iter()
            .all(|spec| spec.label == "tmp-scratch")
    );

    let ParsedArgs::Run(cfg) = parse_args(&args(&[
        "--no-default-cargo-roots",
        "--no-default-tmp-roots",
    ]))?
    else {
        return Err(String::from("expected run"));
    };
    assert!(cfg.cargo_target_roots.is_empty() && cfg.tmp_roots.is_empty());
    assert!(build_specs(&cfg).is_empty());
    Ok(())
}

#[test]
fn json_report_has_schema_and_exit_code_is_zero() -> Result<(), String> {
    let dir = TestDir::new("json")?;
    dir.mkdir_with_file("kiln-hot-ship-old")?;
    let argv = args(&[
        "--json",
        "--tmp-root",
        dir.path.to_str().ok_or("non-utf8 path")?,
        "--cargo-target-root",
        dir.path.join("absent").to_str().ok_or("non-utf8 path")?,
    ]);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_with_io(&argv, hours_from_now(48), None, &mut out, &mut err);
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let value: serde_json::Value = serde_json::from_slice(&out).map_err(|e| e.to_string())?;
    assert_eq!(value.pointer("/schema"), Some(&serde_json::json!(SCHEMA)));
    assert_eq!(value.pointer("/mode"), Some(&serde_json::json!("dry-run")));
    assert_eq!(
        value.pointer("/totals/candidates"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        value.pointer("/roots/1/status"),
        Some(&serde_json::json!("missing"))
    );
    Ok(())
}
