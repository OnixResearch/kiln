//! Pure-Rust helpers for `kiln-vein-org` cross-repo structural seam scan workflow.

use crate::gc_tools::util::{
    create_private_temp_dir, is_non_symlink_nonempty_file, resolve_or_build_vein, run_cmd_capture,
    sha256_hex, strict_u64, validate_owner_private_dir, which_executable,
    write_canonical_json_file, write_file_plain,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn has_rs_file(repo_dir: &Path) -> bool {
    const SKIP: &[&str] = &[".git", ".jj", "target", "node_modules", ".direnv"];
    let mut stack = vec![repo_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for item in entries.flatten() {
            let path = item.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            if meta.is_dir() {
                if !SKIP.contains(&name.as_str()) {
                    stack.push(path);
                }
            } else if meta.is_file() && name.ends_with(".rs") {
                return true;
            }
        }
    }
    false
}

fn try_resolve_repo_head(repo_dir: &Path, has_jj: bool) -> Option<String> {
    if repo_dir.join(".git").exists()
        && let Ok((0, out, _)) =
            run_cmd_capture("git", &["rev-parse", "--verify", "HEAD"], Some(repo_dir))
        && !out.trim().is_empty()
    {
        return Some(out.trim().to_owned());
    }
    if has_jj
        && repo_dir.join(".jj").is_dir()
        && let Ok((0, out, _)) = run_cmd_capture(
            "jj",
            &["log", "-r", "@", "-n", "1", "--no-graph", "-T", "commit_id"],
            Some(repo_dir),
        )
        && !out.trim().is_empty()
    {
        return Some(out.trim().to_owned());
    }
    None
}

pub fn vein_org_discover(root_arg: &str) -> i32 {
    let org_root = Path::new(root_arg);
    if !org_root.is_dir() {
        eprintln!("error: org root directory missing: {}", org_root.display());
        return 1;
    }

    let mut subdirs: Vec<(String, PathBuf)> = match fs::read_dir(org_root) {
        Ok(rd) => rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let meta = fs::symlink_metadata(&p).ok()?;
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    Some((name, p))
                } else {
                    None
                }
            })
            .collect(),
        Err(err) => {
            eprintln!("error: failed to list {}: {err}", org_root.display());
            return 1;
        }
    };
    subdirs.sort_by(|a, b| a.0.cmp(&b.0));
    if subdirs.is_empty() {
        eprintln!("error: org root directory is empty: {}", org_root.display());
        return 1;
    }

    let has_jj = which_executable("jj").is_some();
    let mut repos: Vec<String> = Vec::new();
    let mut repo_names: Vec<String> = Vec::new();
    let mut repo_commits: Vec<String> = Vec::new();
    let mut skipped_repos: Vec<String> = Vec::new();

    for (name, dir) in subdirs {
        if !dir.join("Cargo.toml").is_file() {
            continue;
        }
        if !(dir.join(".git").exists() || dir.join(".jj").is_dir()) {
            continue;
        }
        if !has_rs_file(&dir) {
            skipped_repos.push(format!("{name}:no_rs_sources"));
            continue;
        }
        let Some(head) = try_resolve_repo_head(&dir, has_jj) else {
            skipped_repos.push(format!("{name}:unborn_or_unresolved_head"));
            continue;
        };
        repos.push(dir.to_string_lossy().into_owned());
        repo_names.push(name.clone());
        repo_commits.push(format!("{name}:{head}"));
    }

    if repos.len() < 2 {
        eprintln!(
            "error: cross-repo Vein scan requires >= 2 active Rust repos with .rs sources and commits under {}, found {}",
            org_root.display(),
            repos.len()
        );
        return 1;
    }

    let run_dir = match create_private_temp_dir("kiln-vein-org.") {
        Ok(d) => d,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };

    let manifest_text = format!("{}\n", repo_commits.join("\n"));
    let manifest_sha = sha256_hex(manifest_text.as_bytes());
    let short_sha = manifest_sha.get(..24).unwrap_or(&manifest_sha);
    let idempotency_key = format!("vein-org-{short_sha}");

    let _ = write_file_plain(
        &run_dir.join("repos.txt"),
        format!("{}\n", repos.join("\n")).as_bytes(),
    );
    let _ = write_file_plain(&run_dir.join("repo-commits.txt"), manifest_text.as_bytes());

    let manifest = json!({
        "org_root": org_root.to_string_lossy(),
        "repos": repos,
        "repo_names": repo_names,
        "skipped_repos": skipped_repos,
        "repo_commits": repo_commits,
        "manifest_sha256": manifest_sha,
        "base_rev": manifest_sha,
        "idempotency_key": idempotency_key,
        "scope": "project:onix-engineering",
    });
    if let Err(err) =
        write_canonical_json_file(&run_dir.join("manifest.json"), &manifest, Some(0o600))
    {
        eprintln!("error: {err}");
        return 1;
    }

    println!("RUN_DIR={}", run_dir.display());
    0
}

pub fn vein_org_scan(
    vein_bin_opt: Option<&str>,
    vein_dir_opt: Option<&str>,
    raw_stdin: &str,
) -> i32 {
    let matches: Vec<&str> = raw_stdin
        .lines()
        .filter_map(|ln| ln.trim().strip_prefix("RUN_DIR="))
        .filter(|v| !v.is_empty())
        .collect();
    if matches.len() != 1 {
        eprintln!("error: expected exact single RUN_DIR line on stdin");
        return 1;
    }
    let run_dir = match validate_owner_private_dir(
        Path::new(matches.first().copied().unwrap_or("")),
        false,
    ) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };

    let vein_bin = match resolve_or_build_vein(vein_bin_opt, vein_dir_opt) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };

    let manifest: Value = match fs::read_to_string(run_dir.join("manifest.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => {
            eprintln!("error: failed to read manifest.json");
            return 1;
        }
    };

    let repos: Vec<String> = manifest
        .get("repos")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if repos.len() < 2 {
        eprintln!("error: manifest must contain >= 2 repos");
        return 1;
    }

    let mut per_repo = Map::new();
    for repo_str in &repos {
        let rname = Path::new(repo_str)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(repo_str)
            .to_owned();
        let res = Command::new(&vein_bin)
            .args([
                "--json",
                "--min-jaccard",
                "1.0",
                "--max-matches",
                "0",
                repo_str,
            ])
            .output();
        let entry = match res {
            Ok(out) if out.status.success() => {
                let txt = String::from_utf8_lossy(&out.stdout);
                match serde_json::from_str::<Value>(&txt) {
                    Ok(pr) => match pr.as_object() {
                        Some(obj) => {
                            let fi = strict_u64(obj.get("files_indexed"));
                            let ui = strict_u64(obj.get("units_indexed"));
                            let fs_err = strict_u64(obj.get("files_skipped_parse_error"));
                            match (fi, ui, fs_err) {
                                (Some(f), Some(u), Some(s)) => json!({
                                    "ok": true,
                                    "files_indexed": f,
                                    "units_indexed": u,
                                    "files_skipped_parse_error": s,
                                }),
                                _ => json!({
                                    "ok": false,
                                    "files_indexed": 0,
                                    "units_indexed": 0,
                                    "error": "non-integer Vein coverage counters",
                                }),
                            }
                        }
                        None => json!({
                            "ok": false,
                            "files_indexed": 0,
                            "units_indexed": 0,
                            "error": "vein output is not a JSON object",
                        }),
                    },
                    Err(err) => json!({
                        "ok": false,
                        "files_indexed": 0,
                        "units_indexed": 0,
                        "error": err.to_string(),
                    }),
                }
            }
            Ok(out) => {
                let err_s: String = String::from_utf8_lossy(&out.stderr)
                    .trim()
                    .chars()
                    .take(200)
                    .collect();
                json!({
                    "ok": false,
                    "files_indexed": 0,
                    "units_indexed": 0,
                    "error": err_s,
                })
            }
            Err(err) => json!({
                "ok": false,
                "files_indexed": 0,
                "units_indexed": 0,
                "error": err.to_string(),
            }),
        };
        per_repo.insert(rname, entry);
    }

    if let Err(err) = write_canonical_json_file(
        &run_dir.join("per-repo-coverage.json"),
        &Value::Object(per_repo),
        Some(0o600),
    ) {
        eprintln!("error: {err}");
        return 1;
    }

    let report_path = run_dir.join("org-vein-report.json");
    let mneme_path = run_dir.join("mneme-candidates.json");
    let base_rev = manifest
        .get("base_rev")
        .and_then(Value::as_str)
        .unwrap_or("");
    let scope = manifest.get("scope").and_then(Value::as_str).unwrap_or("");
    let idemp = manifest
        .get("idempotency_key")
        .and_then(Value::as_str)
        .unwrap_or("");

    let out = match Command::new(&vein_bin)
        .args([
            "--json",
            "--cross-repo-only",
            "--min-jaccard",
            "0.45",
            "--max-matches",
            "100000",
            "--emit-mneme",
        ])
        .arg(&mneme_path)
        .args([
            "--base-rev",
            base_rev,
            "--scope",
            scope,
            "--idempotency-key",
            idemp,
        ])
        .args(&repos)
        .output()
    {
        Ok(o) => o,
        Err(err) => {
            eprintln!("error: failed to run vein: {err}");
            return 1;
        }
    };
    if !out.status.success() {
        eprintln!("{}", String::from_utf8_lossy(&out.stderr));
        return out.status.code().unwrap_or(1);
    }
    if let Err(err) = write_file_plain(&report_path, &out.stdout) {
        eprintln!("error: {err}");
        return 1;
    }
    if !is_non_symlink_nonempty_file(&report_path) {
        eprintln!("error: empty org-vein-report.json");
        return 1;
    }
    if !is_non_symlink_nonempty_file(&mneme_path) {
        eprintln!("error: empty mneme-candidates.json");
        return 1;
    }

    println!("RUN_DIR={}", run_dir.display());
    0
}

fn strict_unit_interval_f64(val: Option<&Value>) -> Option<f64> {
    match val {
        Some(Value::Number(n)) => {
            let f = n.as_f64()?;
            if f.is_finite() && (0.0..=1.0).contains(&f) {
                Some(f)
            } else {
                None
            }
        }
        _ => None,
    }
}

type NodeKey = (String, String, String, u64);

fn uf_find(parent: &mut BTreeMap<NodeKey, NodeKey>, mut x: NodeKey) -> NodeKey {
    while let Some(p) = parent.get(&x).cloned() {
        if p == x {
            return x;
        }
        if let Some(gp) = parent.get(&p).cloned() {
            parent.insert(x.clone(), gp.clone());
            x = gp;
        } else {
            return p;
        }
    }
    x
}

fn uf_union(parent: &mut BTreeMap<NodeKey, NodeKey>, a: NodeKey, b: NodeKey) {
    let ra = uf_find(parent, a);
    let rb = uf_find(parent, b);
    if ra != rb {
        parent.insert(rb, ra);
    }
}

pub fn vein_org_cluster(raw_stdin: &str) -> i32 {
    let matches_in: Vec<&str> = raw_stdin
        .lines()
        .filter_map(|ln| ln.trim().strip_prefix("RUN_DIR="))
        .filter(|v| !v.is_empty())
        .collect();
    if matches_in.len() != 1 {
        println!("VEIN_ORG_VERDICT=FAIL");
        return 0;
    }
    let run_dir_path = PathBuf::from(matches_in.first().copied().unwrap_or(""));

    let outcome = (|| -> Result<(), String> {
        let run_dir = validate_owner_private_dir(&run_dir_path, false)?;
        let load_json = |name: &str| -> Result<Value, String> {
            let raw = fs::read_to_string(run_dir.join(name))
                .map_err(|e| format!("failed to read {name}: {e}"))?;
            serde_json::from_str(&raw).map_err(|e| format!("invalid JSON in {name}: {e}"))
        };

        let manifest = load_json("manifest.json")?;
        let per_repo = load_json("per-repo-coverage.json")?;
        let report = load_json("org-vein-report.json")?;
        let mneme = load_json("mneme-candidates.json")?;

        let repo_names: Vec<String> = manifest
            .get("repo_names")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let repo_set: BTreeSet<String> = repo_names.iter().cloned().collect();
        if repo_set.len() < 2 {
            return Err(String::from("scan manifest covers fewer than 2 Rust repos"));
        }
        let Some(per_repo_obj) = per_repo.as_object() else {
            return Err(String::from("per-repo-coverage.json is not a JSON object"));
        };

        let mut indexed_repos = Vec::new();
        for rname in &repo_set {
            if let Some(entry) = per_repo_obj.get(rname).and_then(Value::as_object)
                && entry.get("ok").and_then(Value::as_bool) == Some(true)
                && let (Some(fi), Some(ui)) = (
                    strict_u64(entry.get("files_indexed")),
                    strict_u64(entry.get("units_indexed")),
                )
                && fi >= 1
                && ui >= 1
            {
                indexed_repos.push(rname.clone());
            }
        }
        if indexed_repos.len() < 2 {
            return Err(format!(
                "fewer than 2 distinct repos successfully indexed by Vein (indexed={})",
                indexed_repos.len()
            ));
        }

        let Some(report_obj) = report.as_object() else {
            return Err(String::from("org-vein-report.json is not a JSON object"));
        };
        for req_key in [
            "files_indexed",
            "files_skipped_parse_error",
            "units_indexed",
            "matches",
            "repeated_types",
        ] {
            if !report_obj.contains_key(req_key) {
                return Err(format!("org-vein-report.json missing key: {req_key}"));
            }
        }
        let files_indexed = strict_u64(report_obj.get("files_indexed"))
            .ok_or_else(|| String::from("invalid integer field files_indexed"))?;
        let _files_skipped = strict_u64(report_obj.get("files_skipped_parse_error"))
            .ok_or_else(|| String::from("invalid integer field files_skipped_parse_error"))?;
        let units_indexed = strict_u64(report_obj.get("units_indexed"))
            .ok_or_else(|| String::from("invalid integer field units_indexed"))?;
        let matches = report_obj
            .get("matches")
            .and_then(Value::as_array)
            .ok_or_else(|| String::from("matches must be an array"))?;
        let repeated_types = report_obj
            .get("repeated_types")
            .and_then(Value::as_array)
            .ok_or_else(|| String::from("repeated_types must be an array"))?;

        if files_indexed < 2 || units_indexed < 2 {
            return Err(format!(
                "insufficient Vein scan coverage: files_indexed={files_indexed}, units_indexed={units_indexed}"
            ));
        }

        let parse_unit = |u: Option<&Value>, side: &str| -> Result<NodeKey, String> {
            let Some(obj) = u.and_then(Value::as_object) else {
                return Err(format!("match {side} is not an object"));
            };
            let req_str = |k: &str| -> Result<String, String> {
                obj.get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| format!("match {side}.{k} must be a non-empty string"))
            };
            let repo = req_str("repo")?;
            let path = req_str("path")?;
            let symbol = req_str("symbol")?;
            let _blake3 = req_str("blake3")?;
            if !repo_set.contains(&repo) {
                return Err(format!(
                    "match {side}.repo not in discovered repo set: {repo}"
                ));
            }
            let start_line = strict_u64(obj.get("start_line"))
                .filter(|&v| v >= 1)
                .ok_or_else(|| format!("match {side}.start_line must be a positive integer"))?;
            Ok((repo, path, symbol, start_line))
        };

        let mut parsed_edges: Vec<(NodeKey, NodeKey, f64)> = Vec::with_capacity(matches.len());
        for (idx, m) in matches.iter().enumerate() {
            let Some(m_obj) = m.as_object() else {
                return Err(format!("match[{idx}] is not an object"));
            };
            let lk = parse_unit(m_obj.get("left"), &format!("matches[{idx}].left"))?;
            let rk = parse_unit(m_obj.get("right"), &format!("matches[{idx}].right"))?;
            if lk.0 == rk.0 {
                return Err(format!(
                    "match[{idx}] is same-repo despite --cross-repo-only"
                ));
            }
            let jaccard = strict_unit_interval_f64(m_obj.get("jaccard")).ok_or_else(|| {
                format!("match[{idx}].jaccard must be a finite float in [0.0, 1.0]")
            })?;
            let _containment =
                strict_unit_interval_f64(m_obj.get("containment")).ok_or_else(|| {
                    format!("match[{idx}].containment must be a finite float in [0.0, 1.0]")
                })?;
            parsed_edges.push((lk, rk, jaccard));
        }

        let mut valid_repeated_types: Vec<(String, Vec<String>)> = Vec::new();
        for (idx, rt) in repeated_types.iter().enumerate() {
            let Some(rt_obj) = rt.as_object() else {
                return Err(format!("repeated_types[{idx}] is not an object"));
            };
            let tname = rt_obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| format!("repeated_types[{idx}].name invalid"))?;
            let trepos_arr = rt_obj
                .get("repos")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("repeated_types[{idx}].repos invalid"))?;
            let mut trepos_set = BTreeSet::new();
            for r in trepos_arr {
                let Some(rs) = r.as_str() else {
                    return Err(format!(
                        "repeated_types[{idx}].repos contains invalid repo identity"
                    ));
                };
                if !repo_set.contains(rs) {
                    return Err(format!(
                        "repeated_types[{idx}].repos contains invalid repo identity"
                    ));
                }
                trepos_set.insert(rs.to_owned());
            }
            let rc = strict_u64(rt_obj.get("repo_count"))
                .ok_or_else(|| format!("repeated_types[{idx}].repo_count mismatch"))?;
            if rc as usize != trepos_set.len() {
                return Err(format!("repeated_types[{idx}].repo_count mismatch"));
            }
            valid_repeated_types.push((tname.to_owned(), trepos_set.into_iter().collect()));
        }

        // Strict Mneme v1 schema validation
        let Some(mneme_obj) = mneme.as_object() else {
            return Err(String::from("mneme-candidates.json is not a JSON object"));
        };
        if mneme_obj.get("format").and_then(Value::as_str) != Some("mneme.workspace-command")
            || strict_u64(mneme_obj.get("version")) != Some(1)
        {
            return Err(String::from("invalid mneme format or version"));
        }
        if mneme_obj.get("baseRevision") != manifest.get("base_rev") {
            return Err(String::from("mneme baseRevision mismatch"));
        }
        if mneme_obj.get("idempotencyKey") != manifest.get("idempotency_key") {
            return Err(String::from("mneme idempotencyKey mismatch"));
        }
        if mneme_obj.get("actor").and_then(Value::as_str) != Some("vein-analyzer") {
            return Err(String::from("mneme actor mismatch"));
        }
        let scope_str = manifest.get("scope").and_then(Value::as_str).unwrap_or("");
        let (sc_class, sc_local) = scope_str.split_once(':').unwrap_or(("", ""));
        let expected_scope = json!({"class": sc_class, "local": sc_local});
        if mneme_obj.get("scope") != Some(&expected_scope) {
            return Err(String::from("mneme scope mismatch"));
        }
        if !mneme_obj.get("records").is_some_and(Value::is_array) {
            return Err(String::from("mneme records must be an array"));
        }

        // Union-find clustering
        let mut parent: BTreeMap<NodeKey, NodeKey> = BTreeMap::new();
        for (lk, rk, _) in &parsed_edges {
            parent.entry(lk.clone()).or_insert_with(|| lk.clone());
            parent.entry(rk.clone()).or_insert_with(|| rk.clone());
            uf_union(&mut parent, lk.clone(), rk.clone());
        }

        let keys: Vec<NodeKey> = parent.keys().cloned().collect();
        let mut comp_nodes: BTreeMap<NodeKey, Vec<NodeKey>> = BTreeMap::new();
        for k in keys {
            let root = uf_find(&mut parent, k.clone());
            comp_nodes.entry(root).or_default().push(k);
        }
        let mut comp_edges: BTreeMap<NodeKey, Vec<f64>> = BTreeMap::new();
        for (lk, _, jaccard) in &parsed_edges {
            let root = uf_find(&mut parent, lk.clone());
            comp_edges.entry(root).or_default().push(*jaccard);
        }

        #[derive(Debug)]
        struct Cluster {
            repo_count: usize,
            repos: Vec<String>,
            max_jaccard: f64,
            members: Vec<NodeKey>,
            symbols: Vec<String>,
            edge_count: usize,
        }

        let mut tri_clusters: Vec<Cluster> = Vec::new();
        for (root, mut members) in comp_nodes {
            members.sort();
            let crepos: Vec<String> = members
                .iter()
                .map(|m| m.0.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            if crepos.len() < 3 {
                continue;
            }
            let edges = comp_edges.get(&root).cloned().unwrap_or_default();
            let max_j = edges.iter().copied().fold(0.0f64, f64::max);
            let symbols: Vec<String> = members
                .iter()
                .map(|m| m.2.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            tri_clusters.push(Cluster {
                repo_count: crepos.len(),
                repos: crepos,
                max_jaccard: max_j,
                members,
                symbols,
                edge_count: edges.len(),
            });
        }
        tri_clusters.sort_by(|a, b| {
            b.repo_count
                .cmp(&a.repo_count)
                .then_with(|| b.max_jaccard.total_cmp(&a.max_jaccard))
                .then_with(|| a.repos.cmp(&b.repos))
        });

        let mut tri_types: Vec<(String, Vec<String>)> = valid_repeated_types
            .into_iter()
            .filter(|(_, rs)| rs.len() >= 3)
            .collect();
        tri_types.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));

        let manifest_sha = manifest
            .get("manifest_sha256")
            .and_then(Value::as_str)
            .unwrap_or("");
        let idemp_key = manifest
            .get("idempotency_key")
            .and_then(Value::as_str)
            .unwrap_or("");

        let mut lines = vec![
            String::from("# OnixResearch Cross-Repo Vein Seam Proposals"),
            String::new(),
            format!("- Repos scanned: {}", repo_names.len()),
            format!(
                "- Repos indexed (>=1 file and >=1 unit): {}",
                indexed_repos.len()
            ),
            format!("- Manifest SHA-256: `{manifest_sha}`"),
            format!("- Idempotency key: `{idemp_key}`"),
            format!("- Files indexed: {files_indexed}"),
            format!("- Units indexed: {units_indexed}"),
            format!("- Cross-repo matches: {}", matches.len()),
            format!(
                "- Clone clusters spanning >=3 repos: {}",
                tri_clusters.len()
            ),
            format!(
                "- Repeated domain types spanning >=3 repos: {}",
                tri_types.len()
            ),
            String::new(),
            String::from("## Clone Clusters (>=3 Repos)"),
            String::new(),
        ];

        if tri_clusters.is_empty() {
            lines.push(String::from(
                "No structural clone clusters spanned 3 or more repositories at min-jaccard 0.45.",
            ));
        } else {
            for (idx, c) in tri_clusters.iter().enumerate() {
                let sym_list = c
                    .symbols
                    .iter()
                    .take(8)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                lines.push(format!(
                    "### Proposal {}: {} repos (max jaccard {:.3})",
                    idx.saturating_add(1),
                    c.repo_count,
                    c.max_jaccard
                ));
                lines.push(format!("- Repos: {}", c.repos.join(", ")));
                lines.push(format!("- Symbols: {sym_list}"));
                lines.push(format!("- Matched edges: {}", c.edge_count));
                for (repo, path, sym, start) in c.members.iter().take(12) {
                    lines.push(format!("  - `{repo}` `{path}:{start}` (`{sym}`)"));
                }
                lines.push(String::from(
                    "- Cairn action: open a shared-seam proposal extracting the common pure core type or helper into an already-shared contract crate.",
                ));
                lines.push(String::new());
            }
        }

        lines.push(String::new());
        lines.push(String::from("## Repeated Domain Types (>=3 Repos)"));
        lines.push(String::new());
        if tri_types.is_empty() {
            lines.push(String::from(
                "No non-generic repeated domain types spanned 3 or more repositories.",
            ));
        } else {
            for (tname, trepos) in &tri_types {
                lines.push(format!(
                    "- `{tname}` ({} repos): {}",
                    trepos.len(),
                    trepos.join(", ")
                ));
            }
        }

        write_file_plain(
            &run_dir.join("cairn-seam-proposals.md"),
            format!("{}\n", lines.join("\n")).as_bytes(),
        )?;
        let summary = [
            String::from("verdict=PASS"),
            format!("repos={}", repo_names.len()),
            format!("indexed_repos={}", indexed_repos.len()),
            format!("files_indexed={files_indexed}"),
            format!("units_indexed={units_indexed}"),
            format!("matches={}", matches.len()),
            format!("clusters_ge3={}", tri_clusters.len()),
            format!("repeated_types_ge3={}", tri_types.len()),
            format!("manifest_sha256={manifest_sha}"),
        ];
        write_file_plain(
            &run_dir.join("summary.txt"),
            format!("{}\n", summary.join("\n")).as_bytes(),
        )?;
        Ok(())
    })();

    match outcome {
        Ok(()) => println!("VEIN_ORG_VERDICT=PASS"),
        Err(err) => {
            let _ = write_file_plain(
                &run_dir_path.join("summary.txt"),
                format!("verdict=FAIL\nerror={err}\n").as_bytes(),
            );
            println!("VEIN_ORG_VERDICT=FAIL");
        }
    }
    0
}
