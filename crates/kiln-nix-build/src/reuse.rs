use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use kiln_ci_core::nix_ci::{
    BuildReuseDisposition, CachedBuildHit, GcRootPlan, ObservedDerivation, plan_build_reuse,
    plan_latest_branch_gc_roots,
};
use serde::{Deserialize, Serialize};

/// Maximum number of cached build hits retained in [`BuildReuseStore`].
pub const MAX_REUSE_CACHE_ENTRIES: usize = 10_000;
/// Maximum byte size permitted for a persisted [`BuildReuseStore`] JSON file (4 MiB).
pub const MAX_REUSE_CACHE_BYTES: u64 = 4 * 1024 * 1024;

const NIX_STORE_PREFIX: &str = "/nix/store/";
static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Bounded on-disk cache mapping realized Nix derivation hashes to store output paths.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildReuseStore {
    hits: Vec<CachedBuildHit>,
}

impl BuildReuseStore {
    /// Creates an empty [`BuildReuseStore`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of cached derivation entries currently stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.hits.len()
    }

    /// Returns `true` when no cached build hits are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }

    /// Returns the slice of cached build hits currently held in memory.
    #[must_use]
    pub fn hits(&self) -> &[CachedBuildHit] {
        &self.hits
    }

    /// Loads a bounded JSON reuse store from `path`.
    ///
    /// Returns an empty store if `path` does not exist. Rejects non-regular
    /// files, files exceeding [`MAX_REUSE_CACHE_BYTES`], malformed JSON, or
    /// payloads exceeding [`MAX_REUSE_CACHE_ENTRIES`] or containing invalid hits.
    ///
    /// # Errors
    /// Returns an error description if the file cannot be read, exceeds bounds,
    /// or fails JSON/invariant validation.
    pub fn load(path: &Path) -> Result<Self, String> {
        let metadata = match fs::metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(format!("cannot stat {}: {error}", path.display())),
        };
        if !metadata.is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        if metadata.len() > MAX_REUSE_CACHE_BYTES {
            return Err(format!(
                "{} exceeds maximum reuse cache size ({} > {} bytes)",
                path.display(),
                metadata.len(),
                MAX_REUSE_CACHE_BYTES
            ));
        }

        let file =
            File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
        let mut bytes = Vec::new();
        file.take(MAX_REUSE_CACHE_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if bytes.len() as u64 > MAX_REUSE_CACHE_BYTES {
            return Err(format!(
                "{} exceeds maximum reuse cache size ({} bytes)",
                path.display(),
                MAX_REUSE_CACHE_BYTES
            ));
        }

        let store: Self = serde_json::from_slice(&bytes)
            .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
        if store.hits.len() > MAX_REUSE_CACHE_ENTRIES {
            return Err(format!(
                "{} exceeds MAX_REUSE_CACHE_ENTRIES ({})",
                path.display(),
                MAX_REUSE_CACHE_ENTRIES
            ));
        }
        for hit in &store.hits {
            validate_hit_fields(&hit.drv_hash, &hit.output_paths)?;
        }
        Ok(store)
    }

    /// Records a realized derivation hit, updating an existing entry when
    /// `built_at_ms` is at least as recent and evicting the oldest
    /// `built_at_ms` entries whenever capacity exceeds [`MAX_REUSE_CACHE_ENTRIES`].
    ///
    /// # Errors
    /// Returns an error description if `drv_hash` or `output_paths` is empty or
    /// contains blank/control-character values.
    pub fn record_hit(
        &mut self,
        drv_hash: String,
        output_paths: Vec<String>,
        built_at_ms: u64,
    ) -> Result<(), String> {
        validate_hit_fields(&drv_hash, &output_paths)?;

        if let Some(existing) = self.hits.iter_mut().find(|hit| hit.drv_hash == drv_hash) {
            if built_at_ms >= existing.built_at_ms {
                existing.output_paths = output_paths;
                existing.built_at_ms = built_at_ms;
            }
            return Ok(());
        }

        self.hits.push(CachedBuildHit {
            drv_hash,
            output_paths,
            built_at_ms,
        });

        while self.hits.len() > MAX_REUSE_CACHE_ENTRIES {
            let Some((oldest_idx, _)) = self
                .hits
                .iter()
                .enumerate()
                .min_by_key(|(_, hit)| hit.built_at_ms)
            else {
                break;
            };
            self.hits.remove(oldest_idx);
        }

        Ok(())
    }

    /// Atomically persists the reuse store to `path` via a sibling temp file
    /// and rename in the same parent directory.
    ///
    /// # Errors
    /// Returns an error description if serialization exceeds
    /// [`MAX_REUSE_CACHE_BYTES`] or any filesystem operation fails.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(self)
            .map_err(|error| format!("cannot encode reuse cache: {error}"))?;
        if bytes.len() as u64 > MAX_REUSE_CACHE_BYTES {
            return Err(format!(
                "reuse cache exceeds maximum size ({} > {} bytes)",
                bytes.len(),
                MAX_REUSE_CACHE_BYTES
            ));
        }

        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        if let Some(dir) = parent {
            fs::create_dir_all(dir)
                .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
        }

        let file_name = path
            .file_name()
            .ok_or_else(|| format!("{} must include a file name", path.display()))?;
        let pid = std::process::id();
        let (tmp_path, mut tmp_file) = loop {
            let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
            let mut tmp_name = file_name.to_os_string();
            tmp_name.push(format!(".tmp.{pid}.{seq}"));
            let candidate = match parent {
                Some(dir) => dir.join(tmp_name),
                None => PathBuf::from(tmp_name),
            };
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => break (candidate, file),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!("cannot create {}: {error}", candidate.display()));
                }
            }
        };

        if let Err(error) = tmp_file
            .write_all(&bytes)
            .and_then(|()| tmp_file.sync_all())
        {
            drop(tmp_file);
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("cannot write {}: {error}", tmp_path.display()));
        }
        drop(tmp_file);

        if let Err(error) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("cannot publish {}: {error}", path.display()));
        }

        if let Some(directory) = parent.and_then(|dir| File::open(dir).ok()) {
            let _ = directory.sync_all();
        }
        Ok(())
    }

    /// Plans cross-commit build reuse dispositions for `observed` derivations.
    #[must_use]
    pub fn plan(&self, observed: &[ObservedDerivation]) -> Vec<BuildReuseDisposition> {
        plan_build_reuse(observed, &self.hits)
    }
}

/// Atomically updates latest-branch Nix GC root symlinks in `gc_root_dir` and
/// prunes stale symlinks belonging to `branch`.
///
/// Creates `gc_root_dir` if absent, delegates symlink planning to
/// [`plan_latest_branch_gc_roots`], replaces each kept symlink via
/// `<name>.tmp.<pid>` + `fs::rename`, and removes stale symlinks for `branch`
/// while leaving other branches' symlinks untouched.
///
/// # Errors
/// Returns an error description if any target path does not start with
/// `/nix/store/`, contains `..` or invalid path segments, planning fails, or
/// any filesystem operation fails.
pub fn pin_latest_branch_gc_roots(
    gc_root_dir: &Path,
    branch: &str,
    new_outputs: &[(String, String)],
) -> Result<GcRootPlan, String> {
    for (_, target) in new_outputs {
        validate_store_target(target)?;
    }

    let existing = read_existing_symlink_names(gc_root_dir)?;
    let plan = plan_latest_branch_gc_roots(branch, new_outputs, &existing)
        .map_err(|diag| format!("{}: {}", diag.code, diag.message))?;

    fs::create_dir_all(gc_root_dir)
        .map_err(|error| format!("cannot create {}: {error}", gc_root_dir.display()))?;

    let pid = std::process::id();
    for (name, target) in &plan.keep_symlinks {
        let final_path = gc_root_dir.join(name);
        let tmp_path = gc_root_dir.join(format!("{name}.tmp.{pid}"));
        clear_existing_temp_entry(&tmp_path)?;
        create_symlink(Path::new(target), &tmp_path).map_err(|error| {
            format!("cannot create temp symlink {}: {error}", tmp_path.display())
        })?;
        if let Err(error) = fs::rename(&tmp_path, &final_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "cannot replace GC root {}: {error}",
                final_path.display()
            ));
        }
    }

    for stale_name in &plan.prune_symlinks {
        let stale_path = gc_root_dir.join(stale_name);
        match fs::symlink_metadata(&stale_path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                fs::remove_file(&stale_path).map_err(|error| {
                    format!("cannot prune GC root {}: {error}", stale_path.display())
                })?;
            }
            Ok(_) => {
                return Err(format!(
                    "refusing to prune non-symlink entry {}",
                    stale_path.display()
                ));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "cannot inspect stale GC root {}: {error}",
                    stale_path.display()
                ));
            }
        }
    }

    if let Ok(directory) = File::open(gc_root_dir) {
        let _ = directory.sync_all();
    }

    Ok(plan)
}

fn validate_hit_fields(drv_hash: &str, output_paths: &[String]) -> Result<(), String> {
    if drv_hash.trim().is_empty() || drv_hash.chars().any(char::is_control) {
        return Err("drv_hash must be non-empty without control characters".to_string());
    }
    if output_paths.is_empty() {
        return Err("output_paths must not be empty".to_string());
    }
    for path in output_paths {
        if path.trim().is_empty() || path.chars().any(char::is_control) {
            return Err(
                "output_paths entries must be non-empty without control characters".to_string(),
            );
        }
    }
    Ok(())
}

fn validate_store_target(target: &str) -> Result<(), String> {
    if target.chars().any(char::is_control) || target != target.trim() {
        return Err(
            "GC root target must not contain control characters or surrounding whitespace"
                .to_string(),
        );
    }
    if target.contains('\\') {
        return Err(format!("GC root target must not contain `\\`: {target}"));
    }
    if target.contains("..") {
        return Err(format!("GC root target must not contain `..`: {target}"));
    }
    let Some(rest) = target.strip_prefix(NIX_STORE_PREFIX) else {
        return Err(format!(
            "GC root target must start with {NIX_STORE_PREFIX}: {target}"
        ));
    };
    if rest.is_empty() || rest.split('/').any(|seg| seg.is_empty() || seg == ".") {
        return Err(format!(
            "GC root target is not a valid Nix store path: {target}"
        ));
    }
    Ok(())
}

fn read_existing_symlink_names(gc_root_dir: &Path) -> Result<Vec<String>, String> {
    let entries = match fs::read_dir(gc_root_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("cannot read {}: {error}", gc_root_dir.display())),
    };

    let mut names = Vec::new();
    for entry_result in entries {
        let entry = entry_result
            .map_err(|error| format!("cannot read entry in {}: {error}", gc_root_dir.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("cannot inspect {}: {error}", entry.path().display()))?;
        if file_type.is_symlink() {
            let name = entry.file_name().into_string().map_err(|_| {
                format!(
                    "symlink name in {} is not valid UTF-8",
                    gc_root_dir.display()
                )
            })?;
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn clear_existing_temp_entry(tmp_path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(tmp_path) {
        Ok(_) => fs::remove_file(tmp_path).map_err(|error| {
            format!(
                "cannot remove stale temp path {}: {error}",
                tmp_path.display()
            )
        }),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "cannot stat temp path {}: {error}",
            tmp_path.display()
        )),
    }
}

#[cfg(unix)]
fn create_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn create_symlink(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "symlink creation is only supported on Unix targets",
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use kiln_ci_core::nix_ci::{BuildReuseDisposition, ObservedDerivation};
    use tempfile::tempdir;

    use super::{
        BuildReuseStore, MAX_REUSE_CACHE_BYTES, MAX_REUSE_CACHE_ENTRIES, pin_latest_branch_gc_roots,
    };

    #[test]
    fn reuse_store_roundtrip_and_cross_commit_hit_vs_miss() -> Result<(), String> {
        let dir = tempdir().map_err(|e| e.to_string())?;
        let cache_path = dir.path().join("nested").join("reuse-cache.json");

        let empty = BuildReuseStore::load(&cache_path)?;
        assert!(empty.is_empty());

        let mut store = BuildReuseStore::new();
        let out_pkg = "/nix/store/11111111111111111111111111111111-pkg".to_string();
        store.record_hit("drv-hash-hit".to_string(), vec![out_pkg.clone()], 1_000)?;
        // Older timestamp for same drv_hash does not clobber newer hit.
        store.record_hit(
            "drv-hash-hit".to_string(),
            vec!["/nix/store/stale-pkg".to_string()],
            500,
        )?;
        store.save(&cache_path)?;

        let reloaded = BuildReuseStore::load(&cache_path)?;
        assert_eq!(reloaded, store);
        assert_eq!(reloaded.len(), 1);

        let observed = vec![
            ObservedDerivation {
                attr_path: "packages.x86_64-linux.pkg".to_string(),
                drv_hash: "drv-hash-hit".to_string(),
                output_paths: vec![out_pkg.clone()],
            },
            ObservedDerivation {
                attr_path: "packages.x86_64-linux.changed".to_string(),
                drv_hash: "drv-hash-miss".to_string(),
                output_paths: vec![
                    "/nix/store/22222222222222222222222222222222-changed".to_string(),
                ],
            },
        ];

        let plan = reloaded.plan(&observed);
        assert_eq!(
            plan,
            vec![
                BuildReuseDisposition::ReuseCached {
                    attr_path: "packages.x86_64-linux.pkg".to_string(),
                    drv_hash: "drv-hash-hit".to_string(),
                    output_paths: vec![out_pkg],
                },
                BuildReuseDisposition::MustBuild {
                    attr_path: "packages.x86_64-linux.changed".to_string(),
                    drv_hash: "drv-hash-miss".to_string(),
                },
            ]
        );
        Ok(())
    }

    #[test]
    fn reuse_store_rejects_invalid_record_inputs() {
        let mut store = BuildReuseStore::new();
        assert!(
            store
                .record_hit(
                    String::new(),
                    vec!["/nix/store/11111111111111111111111111111111-a".to_string()],
                    10
                )
                .is_err()
        );
        assert!(
            store
                .record_hit(
                    "   ".to_string(),
                    vec!["/nix/store/11111111111111111111111111111111-a".to_string()],
                    10
                )
                .is_err()
        );
        assert!(
            store
                .record_hit("drv-a".to_string(), Vec::new(), 10)
                .is_err()
        );
        assert!(
            store
                .record_hit("drv-a".to_string(), vec![String::new()], 10)
                .is_err()
        );
    }

    #[test]
    fn reuse_store_rejects_oversized_and_malformed_files() -> Result<(), String> {
        let dir = tempdir().map_err(|e| e.to_string())?;

        let malformed = dir.path().join("malformed.json");
        fs::write(&malformed, b"{not valid json").map_err(|e| e.to_string())?;
        assert!(BuildReuseStore::load(&malformed).is_err());

        let unknown_field = dir.path().join("unknown-field.json");
        fs::write(&unknown_field, br#"{"hits":[],"extra":1}"#).map_err(|e| e.to_string())?;
        assert!(BuildReuseStore::load(&unknown_field).is_err());

        let oversized = dir.path().join("oversized.json");
        let oversized_len = usize::try_from(MAX_REUSE_CACHE_BYTES)
            .map_err(|e| e.to_string())?
            .saturating_add(1);
        fs::write(&oversized, vec![b' '; oversized_len]).map_err(|e| e.to_string())?;
        assert!(BuildReuseStore::load(&oversized).is_err());

        assert!(BuildReuseStore::load(dir.path()).is_err());
        Ok(())
    }

    #[test]
    fn reuse_store_evicts_oldest_entries_above_capacity() -> Result<(), String> {
        let mut store = BuildReuseStore::new();
        let total = MAX_REUSE_CACHE_ENTRIES + 5;
        for idx in 0..total {
            let built_at_ms = u64::try_from(idx + 1).map_err(|e| e.to_string())?;
            store.record_hit(
                format!("drv-{idx}"),
                vec![format!("/nix/store/{idx:032}-pkg")],
                built_at_ms,
            )?;
        }
        assert_eq!(store.len(), MAX_REUSE_CACHE_ENTRIES);

        // Inserting an even older timestamp when full evicts that older entry.
        store.record_hit(
            "drv-too-old".to_string(),
            vec!["/nix/store/00000000000000000000000000000000-old".to_string()],
            0,
        )?;
        assert_eq!(store.len(), MAX_REUSE_CACHE_ENTRIES);

        let observed = vec![
            ObservedDerivation {
                attr_path: "evicted-oldest".to_string(),
                drv_hash: "drv-0".to_string(),
                output_paths: Vec::new(),
            },
            ObservedDerivation {
                attr_path: "evicted-fifth".to_string(),
                drv_hash: "drv-4".to_string(),
                output_paths: Vec::new(),
            },
            ObservedDerivation {
                attr_path: "evicted-too-old".to_string(),
                drv_hash: "drv-too-old".to_string(),
                output_paths: Vec::new(),
            },
            ObservedDerivation {
                attr_path: "kept-oldest-remaining".to_string(),
                drv_hash: "drv-5".to_string(),
                output_paths: Vec::new(),
            },
            ObservedDerivation {
                attr_path: "kept-newest".to_string(),
                drv_hash: format!("drv-{}", total - 1),
                output_paths: Vec::new(),
            },
        ];

        let plan = store.plan(&observed);
        assert!(matches!(
            plan.first(),
            Some(BuildReuseDisposition::MustBuild { .. })
        ));
        assert!(matches!(
            plan.get(1),
            Some(BuildReuseDisposition::MustBuild { .. })
        ));
        assert!(matches!(
            plan.get(2),
            Some(BuildReuseDisposition::MustBuild { .. })
        ));
        assert!(matches!(
            plan.get(3),
            Some(BuildReuseDisposition::ReuseCached { .. })
        ));
        assert!(matches!(
            plan.get(4),
            Some(BuildReuseDisposition::ReuseCached { .. })
        ));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn pin_latest_branch_gc_roots_updates_and_prunes_atomically() -> Result<(), String> {
        let dir = tempdir().map_err(|e| e.to_string())?;
        let gc_root_dir = dir.path().join("gc-roots");

        let main_v1 = "/nix/store/11111111111111111111111111111111-main-v1".to_string();
        let stale_v1 = "/nix/store/22222222222222222222222222222222-stale-v1".to_string();
        let feat_v1 = "/nix/store/33333333333333333333333333333333-feat-v1".to_string();

        let plan_main_1 = pin_latest_branch_gc_roots(
            &gc_root_dir,
            "main",
            &[
                ("default".to_string(), main_v1.clone()),
                ("old-pkg".to_string(), stale_v1.clone()),
            ],
        )?;
        assert_eq!(plan_main_1.branch_slug, "main");
        assert!(plan_main_1.prune_symlinks.is_empty());

        let _plan_feat = pin_latest_branch_gc_roots(
            &gc_root_dir,
            "feature/topic-1",
            &[("default".to_string(), feat_v1.clone())],
        )?;

        let main_v2 = "/nix/store/44444444444444444444444444444444-main-v2".to_string();
        let plan_main_2 = pin_latest_branch_gc_roots(
            &gc_root_dir,
            "main",
            &[("default".to_string(), main_v2.clone())],
        )?;
        assert_eq!(
            plan_main_2.prune_symlinks,
            vec!["main--old-pkg".to_string()]
        );

        assert_eq!(
            fs::read_link(gc_root_dir.join("main--default")).map_err(|e| e.to_string())?,
            Path::new(&main_v2)
        );
        assert!(fs::symlink_metadata(gc_root_dir.join("main--old-pkg")).is_err());
        assert_eq!(
            fs::read_link(gc_root_dir.join("feature-topic-1--default"))
                .map_err(|e| e.to_string())?,
            Path::new(&feat_v1)
        );

        let entries: Vec<String> = fs::read_dir(&gc_root_dir)
            .map_err(|e| e.to_string())?
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        assert!(!entries.iter().any(|name| name.contains(".tmp.")));
        assert_eq!(entries.len(), 2);
        Ok(())
    }

    #[test]
    fn pin_latest_branch_gc_roots_rejects_non_store_and_traversal_targets() -> Result<(), String> {
        let dir = tempdir().map_err(|e| e.to_string())?;
        let gc_root_dir = dir.path().join("gc-roots");

        let invalid_targets = [
            "/etc/passwd",
            "relative/store/path",
            "/nix/store",
            "/nix/store/",
            "/nix/store/1111-pkg/../secret",
            "/nix/store/..",
            "/nix/store/./pkg",
            "/nix/store/pkg..bad",
            "/nix/store/pkg//bin",
            "/nix/store/pkg\\bin",
        ];

        for bad in invalid_targets {
            let err = pin_latest_branch_gc_roots(
                &gc_root_dir,
                "main",
                &[("default".to_string(), bad.to_string())],
            );
            assert!(err.is_err(), "expected rejection for target {bad}");
        }

        // Rejecting invalid targets must occur before creating gc_root_dir.
        assert!(!gc_root_dir.exists());
        Ok(())
    }
}
