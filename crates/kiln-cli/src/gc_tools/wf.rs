//! Pure-Rust workflow CLI (`kiln-wf`) powering Kiln's Lattice `.ncl` GC/deslopper workflows.

use crate::gc_tools::util::{
    extract_toml_pkg_name, find_kv_in_text, parse_merge_arms, validate_vein_report_value,
    write_canonical_json_file,
};
use crate::gc_tools::{
    wf_arena, wf_arena_verify, wf_blast_unslop, wf_comment_audit, wf_gc_slice, wf_gc_stages,
    wf_hillclimb, wf_vein_org,
};
use serde_json::{Map, Value};
use std::fs;
use std::io::Read;
use std::path::Path;

const USAGE: &str = "\
usage: kiln-wf <subcommand> [args...]

subcommands:
  kv-extract [--arm <label>] [--json-file <path>] [--key <K>]... [--optional] [--flatten] [--bool-true <K>]
  json-write --out <path> [--mode <octal>] [--kv K=V]... [--list-item K=V]...
  toml-pkg <Cargo.toml>
  vein-validate <report.json> [--allow-empty-skip]
  comment-sicko-init --repo <dir>
  comment-sicko-verify [--repo <dir>]
  cross-audit-bundle --repo <dir>
  cross-audit-review
  cross-audit-verify [--repo <dir>]
  blast-radius-init --repo <dir>
  blast-radius-verify --repo <dir>
  unslop-init --repo <dir>
  unslop-verify --repo <dir>
  gc-verdict [--repo <dir>]
  slice-init --repo <dir> [--vein-bin <path>]
  slice-verify --repo <dir>
  hillclimb-init --repo <dir> [--vein-bin <path>]
  hillclimb-post [--repo <dir>]
  hillclimb-enforce [--repo <dir>]
  arena-frame --repo <dir> [--vein-bin <path>]
  arena-judge [--repo <dir>]
  arena-verify [--repo <dir>]
  vein-org-discover --root <dir>
  vein-org-scan [--vein-bin <path>]
  vein-org-cluster
";

fn read_all_stdin() -> String {
    let mut buf = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

fn next_arg(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    let Some(val) = args.get(i.saturating_add(1)) else {
        return Err(format!("{flag} requires a value"));
    };
    *i = i.saturating_add(2);
    Ok(val.clone())
}

fn parse_single_flag_opt(args: &[String], flag: &str) -> Result<Option<String>, String> {
    let eq_prefix = format!("{flag}=");
    let mut found: Option<String> = None;
    let mut i = 0usize;
    while let Some(arg) = args.get(i) {
        if arg == flag {
            found = Some(next_arg(args, &mut i, flag)?);
        } else if let Some(v) = arg.strip_prefix(&eq_prefix) {
            found = Some(v.to_owned());
            i = i.saturating_add(1);
        } else {
            i = i.saturating_add(1);
        }
    }
    Ok(found)
}

fn parse_repo_and_vein(
    args: &[String],
    repo_required: bool,
) -> Result<(String, Option<String>, Option<String>), String> {
    let repo = parse_single_flag_opt(args, "--repo")?;
    let vein = parse_single_flag_opt(args, "--vein-bin")?;
    let vein_dir = parse_single_flag_opt(args, "--vein-dir")?;
    match repo {
        Some(r) if !r.is_empty() => Ok((r, vein, vein_dir)),
        _ if !repo_required => Ok((String::from("."), vein, vein_dir)),
        _ => Err(String::from("--repo <dir> is required")),
    }
}

pub fn kv_extract_from_str(args: &[String], raw_stdin: &str) -> Result<String, String> {
    let mut arm: Option<String> = None;
    let mut json_file: Option<String> = None;
    let mut keys: Vec<String> = Vec::new();
    let mut optional = false;
    let mut flatten = false;
    let mut bool_true_key: Option<String> = None;

    let mut i = 0usize;
    while let Some(arg) = args.get(i) {
        if arg == "--arm" {
            arm = Some(next_arg(args, &mut i, "--arm")?);
        } else if let Some(v) = arg.strip_prefix("--arm=") {
            arm = Some(v.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--json-file" {
            json_file = Some(next_arg(args, &mut i, "--json-file")?);
        } else if let Some(v) = arg.strip_prefix("--json-file=") {
            json_file = Some(v.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--key" {
            keys.push(next_arg(args, &mut i, "--key")?);
        } else if let Some(v) = arg.strip_prefix("--key=") {
            keys.push(v.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--optional" {
            optional = true;
            i = i.saturating_add(1);
        } else if arg == "--flatten" {
            flatten = true;
            i = i.saturating_add(1);
        } else if arg == "--bool-true" {
            bool_true_key = Some(next_arg(args, &mut i, "--bool-true")?);
        } else if let Some(v) = arg.strip_prefix("--bool-true=") {
            bool_true_key = Some(v.to_owned());
            i = i.saturating_add(1);
        } else {
            return Err(format!("unknown kv-extract argument: {arg}"));
        }
    }

    if let Some(jf) = json_file {
        let raw = fs::read_to_string(&jf)
            .map_err(|err| format!("failed to read {jf}: {err}"))?;
        let doc: Value =
            serde_json::from_str(&raw).map_err(|err| format!("invalid JSON in {jf}: {err}"))?;
        let Some(obj) = doc.as_object() else {
            return Err(format!("{jf} is not a JSON object"));
        };
        if let Some(bk) = bool_true_key {
            if obj.get(&bk).and_then(Value::as_bool) == Some(true) {
                return Ok(String::new());
            }
            return Err(format!("{jf}: field {bk:?} is not true"));
        }
        let mut vals = Vec::with_capacity(keys.len());
        for k in &keys {
            let val = match obj.get(k) {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                Some(Value::Bool(b)) => b.to_string(),
                _ => String::new(),
            };
            if val.is_empty() {
                if optional {
                    vals.push(String::new());
                    continue;
                }
                return Err(format!("{jf}: missing or empty field {k:?}"));
            }
            if val.contains('\t') || val.contains('\n') {
                return Err(format!("{jf}: invalid tab/newline in field {k:?}"));
            }
            vals.push(val);
        }
        return Ok(format!("{}\n", vals.join("\t")));
    }

    let trimmed = raw_stdin.trim();
    let parsed_arms = if trimmed.starts_with('[') || trimmed.starts_with('{') {
        parse_merge_arms(trimmed).ok()
    } else {
        None
    };

    let selected_texts: Vec<String> = if let Some(ref arm_name) = arm {
        let Some(ref arms_map) = parsed_arms else {
            return Err(format!("expected merge JSON payload for --arm {arm_name:?}"));
        };
        match arms_map.get(arm_name) {
            Some(v) => vec![v.clone()],
            None => {
                if optional {
                    vec![String::new()]
                } else {
                    return Err(format!("missing arm {arm_name:?} in merge payload"));
                }
            }
        }
    } else if let Some(ref arms_map) = parsed_arms {
        let mut ordered = Vec::new();
        if let Some(tc) = arms_map.get("trusted_context") {
            ordered.push(tc.clone());
        }
        for (k, v) in arms_map {
            if k != "trusted_context" {
                ordered.push(v.clone());
            }
        }
        ordered
    } else {
        vec![raw_stdin.to_owned()]
    };

    if keys.is_empty() {
        let raw_val = selected_texts.first().cloned().unwrap_or_default();
        let trimmed_val = raw_val.trim();
        let out = if flatten {
            trimmed_val.replace(['\t', '\r', '\n'], " ")
        } else {
            trimmed_val.to_owned()
        };
        if out.is_empty() && !optional {
            return Err(String::from("extracted arm value is empty"));
        }
        return Ok(format!("{out}\n"));
    }

    let mut extracted = Vec::with_capacity(keys.len());
    for k in &keys {
        let found = selected_texts
            .iter()
            .find_map(|txt| find_kv_in_text(txt, k));
        match found {
            Some(v) => {
                if v.contains('\t') || v.contains('\n') {
                    return Err(format!("key {k:?} contains forbidden tab/newline"));
                }
                extracted.push(v);
            }
            None => {
                if optional {
                    extracted.push(String::new());
                } else {
                    return Err(format!("missing key {k:?} on stdin"));
                }
            }
        }
    }
    Ok(format!("{}\n", extracted.join("\t")))
}

fn cmd_json_write(args: &[String]) -> i32 {
    let mut out_path: Option<String> = None;
    let mut mode: Option<u32> = None;
    let mut obj = Map::new();

    let mut i = 0usize;
    while let Some(arg) = args.get(i) {
        if arg == "--out" {
            match next_arg(args, &mut i, "--out") {
                Ok(v) => out_path = Some(v),
                Err(err) => {
                    eprintln!("kiln-wf json-write: {err}");
                    return 2;
                }
            }
        } else if let Some(v) = arg.strip_prefix("--out=") {
            out_path = Some(v.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--mode" {
            match next_arg(args, &mut i, "--mode")
                .and_then(|s| u32::from_str_radix(&s, 8).map_err(|_| format!("invalid octal mode: {s}")))
            {
                Ok(m) => mode = Some(m),
                Err(err) => {
                    eprintln!("kiln-wf json-write: {err}");
                    return 2;
                }
            }
        } else if arg == "--kv" {
            match next_arg(args, &mut i, "--kv") {
                Ok(pair) => {
                    if let Some((k, v)) = pair.split_once('=') {
                        obj.insert(k.to_owned(), Value::String(v.to_owned()));
                    } else {
                        eprintln!("kiln-wf json-write: --kv requires K=V, got {pair:?}");
                        return 2;
                    }
                }
                Err(err) => {
                    eprintln!("kiln-wf json-write: {err}");
                    return 2;
                }
            }
        } else if arg == "--list-item" {
            match next_arg(args, &mut i, "--list-item") {
                Ok(pair) => {
                    if let Some((k, v)) = pair.split_once('=') {
                        let entry = obj
                            .entry(k.to_owned())
                            .or_insert_with(|| Value::Array(Vec::new()));
                        if let Value::Array(arr) = entry {
                            arr.push(Value::String(v.to_owned()));
                        }
                    } else {
                        eprintln!("kiln-wf json-write: --list-item requires K=V, got {pair:?}");
                        return 2;
                    }
                }
                Err(err) => {
                    eprintln!("kiln-wf json-write: {err}");
                    return 2;
                }
            }
        } else {
            eprintln!("kiln-wf json-write: unknown argument: {arg}");
            return 2;
        }
    }

    let Some(out) = out_path else {
        eprintln!("kiln-wf json-write: --out <path> is required");
        return 2;
    };
    if let Err(err) = write_canonical_json_file(Path::new(&out), &Value::Object(obj), mode) {
        eprintln!("kiln-wf json-write: {err}");
        return 1;
    }
    0
}

fn cmd_toml_pkg(args: &[String]) -> i32 {
    let Some(path) = args.first() else {
        eprintln!("usage: kiln-wf toml-pkg <Cargo.toml>");
        return 2;
    };
    match extract_toml_pkg_name(Path::new(path)) {
        Ok(name) => {
            println!("{name}");
            0
        }
        Err(err) => {
            eprintln!("kiln-wf toml-pkg: {err}");
            1
        }
    }
}

fn cmd_vein_validate(args: &[String]) -> i32 {
    let mut allow_empty_skip = false;
    let mut path: Option<String> = None;
    for arg in args {
        if arg == "--allow-empty-skip" {
            allow_empty_skip = true;
        } else if arg.starts_with('-') {
            eprintln!("kiln-wf vein-validate: unknown flag: {arg}");
            return 2;
        } else if path.is_none() {
            path = Some(arg.clone());
        } else {
            eprintln!("kiln-wf vein-validate: unexpected positional argument: {arg}");
            return 2;
        }
    }
    let Some(p) = path else {
        eprintln!("usage: kiln-wf vein-validate <report.json> [--allow-empty-skip]");
        return 2;
    };
    let raw = match fs::read_to_string(&p) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("kiln-wf vein-validate: failed to read {p}: {err}");
            return 1;
        }
    };
    let val: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("kiln-wf vein-validate: invalid JSON in {p}: {err}");
            return 1;
        }
    };
    match validate_vein_report_value(&val, allow_empty_skip) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("kiln-wf vein-validate: {err}");
            1
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let Some(subcommand) = args.first().map(String::as_str) else {
        eprint!("{USAGE}");
        return 2;
    };
    if matches!(subcommand, "-h" | "--help") {
        print!("{USAGE}");
        return 0;
    }
    let rest = args.get(1..).unwrap_or(&[]);
    if rest.first().is_some_and(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return 0;
    }

    match subcommand {
        "kv-extract" => {
            let needs_stdin = !rest
                .iter()
                .any(|a| a == "--json-file" || a.starts_with("--json-file="));
            let raw_stdin = if needs_stdin {
                read_all_stdin()
            } else {
                String::new()
            };
            match kv_extract_from_str(rest, &raw_stdin) {
                Ok(out) => {
                    print!("{out}");
                    0
                }
                Err(err) => {
                    eprintln!("kiln-wf kv-extract: {err}");
                    1
                }
            }
        }
        "json-write" => cmd_json_write(rest),
        "toml-pkg" => cmd_toml_pkg(rest),
        "vein-validate" => cmd_vein_validate(rest),
        "comment-sicko-init" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_comment_audit::comment_sicko_init(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf comment-sicko-init: {err}");
                2
            }
        },
        "comment-sicko-verify" => wf_comment_audit::comment_sicko_verify(&read_all_stdin()),
        "cross-audit-bundle" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_comment_audit::cross_audit_bundle(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf cross-audit-bundle: {err}");
                2
            }
        },
        "cross-audit-review" => wf_comment_audit::cross_audit_review(&read_all_stdin()),
        "cross-audit-verify" => wf_comment_audit::cross_audit_verify(&read_all_stdin()),
        "blast-radius-init" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_blast_unslop::blast_radius_init(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf blast-radius-init: {err}");
                2
            }
        },
        "blast-radius-verify" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_blast_unslop::blast_radius_verify(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf blast-radius-verify: {err}");
                2
            }
        },
        "unslop-init" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_blast_unslop::unslop_init(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf unslop-init: {err}");
                2
            }
        },
        "unslop-verify" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_blast_unslop::unslop_verify(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf unslop-verify: {err}");
                2
            }
        },
        "gc-preflight" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_gc_stages::gc_preflight(&repo),
            Err(err) => {
                eprintln!("kiln-wf gc-preflight: {err}");
                2
            }
        },
        "gc-audit-worktree" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_gc_stages::gc_audit_worktree(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf gc-audit-worktree: {err}");
                2
            }
        },
        "gc-audit-vein" => match parse_repo_and_vein(rest, true) {
            Ok((repo, vein, vein_dir)) => wf_gc_stages::gc_audit_vein(
                &repo,
                vein.as_deref(),
                vein_dir.as_deref(),
                &read_all_stdin(),
            ),
            Err(err) => {
                eprintln!("kiln-wf gc-audit-vein: {err}");
                2
            }
        },
        "gc-audit-hygiene" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_gc_stages::gc_audit_hygiene(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf gc-audit-hygiene: {err}");
                2
            }
        },
        "gc-audit-conformance" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_gc_stages::gc_audit_conformance(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf gc-audit-conformance: {err}");
                2
            }
        },
        "gc-mechanical-prepass" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_gc_stages::gc_mechanical_prepass(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf gc-mechanical-prepass: {err}");
                2
            }
        },
        "gc-snapshot-diff" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_gc_stages::gc_snapshot_diff(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf gc-snapshot-diff: {err}");
                2
            }
        },
        "gc-post-verify" => match parse_repo_and_vein(rest, true) {
            Ok((repo, vein, vein_dir)) => wf_gc_stages::gc_post_verify(
                &repo,
                vein.as_deref(),
                vein_dir.as_deref(),
                &read_all_stdin(),
            ),
            Err(err) => {
                eprintln!("kiln-wf gc-post-verify: {err}");
                2
            }
        },
        "gc-verdict" => match parse_single_flag_opt(rest, "--repo") {
            Ok(repo_opt) => wf_gc_slice::gc_verdict(repo_opt.as_deref(), &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf gc-verdict: {err}");
                2
            }
        },
        "slice-init" => match parse_repo_and_vein(rest, true) {
            Ok((repo, vein, vein_dir)) => {
                wf_gc_slice::slice_init(&repo, vein.as_deref(), vein_dir.as_deref())
            }
            Err(err) => {
                eprintln!("kiln-wf slice-init: {err}");
                2
            }
        },
        "slice-vein" => match parse_repo_and_vein(rest, false) {
            Ok((_, vein, vein_dir)) => {
                wf_gc_stages::slice_vein(vein.as_deref(), vein_dir.as_deref(), &read_all_stdin())
            }
            Err(err) => {
                eprintln!("kiln-wf slice-vein: {err}");
                2
            }
        },
        "slice-verify" => match parse_repo_and_vein(rest, true) {
            Ok((repo, _, _)) => wf_gc_slice::slice_verify(&repo, &read_all_stdin()),
            Err(err) => {
                eprintln!("kiln-wf slice-verify: {err}");
                2
            }
        },
        "hillclimb-init" => match parse_repo_and_vein(rest, true) {
            Ok((repo, vein, vein_dir)) => {
                wf_hillclimb::hillclimb_init(&repo, vein.as_deref(), vein_dir.as_deref())
            }
            Err(err) => {
                eprintln!("kiln-wf hillclimb-init: {err}");
                2
            }
        },
        "hillclimb-post" => wf_hillclimb::hillclimb_post(&read_all_stdin()),
        "hillclimb-enforce" => wf_hillclimb::hillclimb_enforce(&read_all_stdin()),
        "arena-frame" => match parse_repo_and_vein(rest, true) {
            Ok((repo, vein, vein_dir)) => {
                wf_arena::arena_frame(&repo, vein.as_deref(), vein_dir.as_deref())
            }
            Err(err) => {
                eprintln!("kiln-wf arena-frame: {err}");
                2
            }
        },
        "arena-judge" => wf_arena::arena_judge(&read_all_stdin()),
        "arena-verify" => wf_arena_verify::arena_verify(&read_all_stdin()),
        "vein-org-discover" => match parse_single_flag_opt(rest, "--root") {
            Ok(Some(root)) if !root.is_empty() => wf_vein_org::vein_org_discover(&root),
            Ok(_) => {
                eprintln!("kiln-wf vein-org-discover: --root <dir> is required");
                2
            }
            Err(err) => {
                eprintln!("kiln-wf vein-org-discover: {err}");
                2
            }
        },
        "vein-org-scan" => match (
            parse_single_flag_opt(rest, "--vein-bin"),
            parse_single_flag_opt(rest, "--vein-dir"),
        ) {
            (Ok(vein), Ok(vein_dir)) => wf_vein_org::vein_org_scan(
                vein.as_deref(),
                vein_dir.as_deref(),
                &read_all_stdin(),
            ),
            (Err(err), _) | (_, Err(err)) => {
                eprintln!("kiln-wf vein-org-scan: {err}");
                2
            }
        },
        "vein-org-cluster" => wf_vein_org::vein_org_cluster(&read_all_stdin()),
        "fail" => match (
            parse_single_flag_opt(rest, "--label"),
            parse_single_flag_opt(rest, "--stdout"),
        ) {
            (Ok(Some(label)), Ok(stdout_line)) if !label.is_empty() => {
                wf_gc_stages::cmd_fail(&label, stdout_line.as_deref())
            }
            (Ok(_), Ok(_)) => {
                eprintln!("kiln-wf fail: --label <LABEL> is required");
                2
            }
            (Err(err), _) | (_, Err(err)) => {
                eprintln!("kiln-wf fail: {err}");
                2
            }
        },
        other => {
            eprintln!("kiln-wf: unknown subcommand: {other}");
            eprint!("{USAGE}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gc_tools::util::create_private_temp_dir;

    #[test]
    fn kv_extract_handles_plain_kv_merge_json_and_json_file() -> Result<(), String> {
        let out = kv_extract_from_str(
            &["--key".into(), "RUN_DIR".into(), "--key".into(), "VEIN_BIN".into()],
            "RUN_DIR=/tmp/x\nVEIN_BIN=/usr/bin/vein\n",
        )?;
        assert_eq!(out, "/tmp/x\t/usr/bin/vein\n");

        let merge_payload = r#"[{"label":"agent_output","value":"RUN_DIR=/tmp/evil\n"},{"label":"trusted_context","value":"RUN_DIR=/tmp/real\nTARGET_REV=abc\n"}]"#;
        let out_merge = kv_extract_from_str(
            &[
                "--arm".into(),
                "trusted_context".into(),
                "--key".into(),
                "RUN_DIR".into(),
                "--key".into(),
                "TARGET_REV".into(),
            ],
            merge_payload,
        )?;
        assert_eq!(out_merge, "/tmp/real\tabc\n");

        // Without --arm, trusted_context is preferred over untrusted arms.
        let out_pref = kv_extract_from_str(&["--key".into(), "RUN_DIR".into()], merge_payload)?;
        assert_eq!(out_pref, "/tmp/real\n");

        // Missing arm fails non-zero.
        assert!(kv_extract_from_str(&["--arm".into(), "missing".into()], merge_payload).is_err());

        // --json-file + --bool-true
        let tmp = create_private_temp_dir("kiln-wf-test.")?;
        let doc_path = tmp.join("doctor.json");
        fs::write(&doc_path, r#"{"ok": true, "RUN_ID": "r1"}"#).map_err(|e| e.to_string())?;
        let ok_res = kv_extract_from_str(
            &[
                "--json-file".into(),
                doc_path.to_string_lossy().into_owned(),
                "--bool-true".into(),
                "ok".into(),
            ],
            "",
        )?;
        assert_eq!(ok_res, "");
        let k_res = kv_extract_from_str(
            &[
                "--json-file".into(),
                doc_path.to_string_lossy().into_owned(),
                "--key".into(),
                "RUN_ID".into(),
            ],
            "",
        )?;
        assert_eq!(k_res, "r1\n");

        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }

    #[test]
    fn toml_pkg_and_vein_validate_work() -> Result<(), String> {
        let tmp = create_private_temp_dir("kiln-wf-toml-test.")?;
        let cargo_toml = tmp.join("Cargo.toml");
        fs::write(&cargo_toml, "[package]\nname = \"onix-kiln-cli\"\nversion = \"0.1.0\"\n")
            .map_err(|e| e.to_string())?;
        assert_eq!(extract_toml_pkg_name(&cargo_toml)?, "onix-kiln-cli");

        let ok_report = tmp.join("ok.json");
        fs::write(
            &ok_report,
            r#"{"files_indexed":3,"files_skipped_parse_error":0,"units_indexed":5,"matches":[]}"#,
        )
        .map_err(|e| e.to_string())?;
        assert_eq!(
            run(&["vein-validate".into(), ok_report.to_string_lossy().into_owned()]),
            0
        );

        let skip_report = tmp.join("skip.json");
        fs::write(
            &skip_report,
            r#"{"matches":[],"scope":"no_touched_crates","skipped":true}"#,
        )
        .map_err(|e| e.to_string())?;
        assert_ne!(
            run(&["vein-validate".into(), skip_report.to_string_lossy().into_owned()]),
            0
        );
        assert_eq!(
            run(&[
                "vein-validate".into(),
                skip_report.to_string_lossy().into_owned(),
                "--allow-empty-skip".into(),
            ]),
            0
        );

        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }
}
