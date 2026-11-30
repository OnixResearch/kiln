//! Real-`jj` + bare Git remote integration tests for the mutating Merge Train shell.
#![allow(clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use kiln_adapter_jj::fixtures::executable as jj_executable;
use kiln_adapter_jj::staging::{
    JjMergeTrainConfig, JjMergeTrainShell, RegeneratorCommand, StagedPrRef,
};
use kiln_provider_api::PortFailure;

fn resolve_on_path(binary: &str) -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(binary))
                .find(|candidate| candidate.is_file())
        })
        .unwrap_or_else(|| panic!("integration test requires `{binary}` on PATH"))
}

fn scratch_dir(name: &str) -> PathBuf {
    let base = std::env::var_os("CARGO_TARGET_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("kiln-jj-mt-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("create scratch dir");
    base
}

fn domain_code<T: std::fmt::Debug>(result: Result<T, PortFailure>) -> String {
    match result {
        Ok(value) => panic!("expected domain failure, got Ok({value:?})"),
        Err(PortFailure::Domain(diag)) => diag.code,
        Err(other) => panic!("expected PortFailure::Domain, got {other:?}"),
    }
}

/// Local bare Git remote + author workspace + dedicated colocated integrator workspace.
struct MergeTrainHarness {
    root: PathBuf,
    remote_bare: PathBuf,
    author_ws: PathBuf,
    integrator_ws: PathBuf,
    jj_exe: PathBuf,
    git_exe: PathBuf,
    cp_exe: PathBuf,
}

impl MergeTrainHarness {
    fn new(name: &str) -> Self {
        let root = scratch_dir(name);
        let remote_bare = root.join("remote.git");
        let author_ws = root.join("author");
        let integrator_ws = root.join("integrator");
        let jj_exe = jj_executable();
        let git_exe = resolve_on_path("git");
        let cp_exe = resolve_on_path("cp");

        let harness = Self {
            root,
            remote_bare,
            author_ws,
            integrator_ws,
            jj_exe,
            git_exe,
            cp_exe,
        };

        harness.run_git(&harness.root, &["init", "--bare", "remote.git"]);
        harness.run_jj(&harness.root, &["git", "init", "--colocate", "author"]);
        harness.run_jj(
            &harness.author_ws,
            &[
                "git",
                "remote",
                "add",
                "origin",
                &harness.remote_bare.to_string_lossy(),
            ],
        );

        harness.write_author("README.md", "base\n");
        harness.write_author(
            "Cargo.lock",
            "header = 1\nversion = 4\nchecksum = \"base\"\nfooter = true\n",
        );
        harness.run_jj(&harness.author_ws, &["describe", "-m", "base commit"]);
        harness.run_jj(
            &harness.author_ws,
            &["bookmark", "create", "dev", "-r", "@"],
        );
        harness.run_jj(
            &harness.author_ws,
            &["git", "push", "--remote", "origin", "--bookmark", "dev"],
        );

        // Clone the bare remote into the dedicated colocated integrator workspace.
        harness.run_jj(
            &harness.root,
            &[
                "git",
                "clone",
                "--colocate",
                &harness.remote_bare.to_string_lossy(),
                "integrator",
            ],
        );
        harness
    }

    fn run_jj(&self, dir: &Path, args: &[&str]) -> String {
        let git_dir = self.git_exe.parent().expect("git parent dir");
        let output = Command::new(&self.jj_exe)
            .current_dir(dir)
            .env_clear()
            .env("PATH", git_dir)
            .env("JJ_CONFIG", "/dev/null")
            .env("JJ_USER", "Author")
            .env("JJ_EMAIL", "author@example.org")
            .args(["--no-pager", "--color", "never"])
            .args(args)
            .output()
            .expect("spawn jj");
        assert!(
            output.status.success(),
            "jj {args:?} failed in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("jj utf8")
    }

    fn run_git(&self, dir: &Path, args: &[&str]) -> String {
        let output = Command::new(&self.git_exe)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {args:?} failed in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("git utf8")
    }

    fn write_author(&self, rel_path: &str, contents: &str) {
        let full = self.author_ws.join(rel_path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("author subdir");
        }
        std::fs::write(full, contents).expect("author write");
    }

    /// Create a single-commit PR branch rooted on `dev` and push it to the bare remote.
    /// Returns the exact 40-char commit SHA.
    fn push_pr(&self, bookmark: &str, files: &[(&str, &str)], message: &str) -> String {
        self.run_jj(&self.author_ws, &["new", "dev"]);
        for (path, contents) in files {
            self.write_author(path, contents);
        }
        self.run_jj(&self.author_ws, &["describe", "-m", message]);
        self.run_jj(
            &self.author_ws,
            &["bookmark", "create", bookmark, "-r", "@"],
        );
        self.run_jj(
            &self.author_ws,
            &["git", "push", "--remote", "origin", "--bookmark", bookmark],
        );
        self.run_jj(
            &self.author_ws,
            &["log", "--no-graph", "-r", bookmark, "-T", "commit_id"],
        )
        .trim()
        .to_owned()
    }

    /// Simulate an urgent direct push straight onto `dev` on the bare remote.
    fn direct_push_dev(&self, path: &str, contents: &str, message: &str) -> String {
        self.run_jj(&self.author_ws, &["new", "dev"]);
        self.write_author(path, contents);
        self.run_jj(&self.author_ws, &["describe", "-m", message]);
        self.run_jj(&self.author_ws, &["bookmark", "set", "dev", "-r", "@"]);
        self.run_jj(
            &self.author_ws,
            &["git", "push", "--remote", "origin", "--bookmark", "dev"],
        );
        self.run_jj(
            &self.author_ws,
            &["log", "--no-graph", "-r", "dev", "-T", "commit_id"],
        )
        .trim()
        .to_owned()
    }

    fn remote_ref_sha(&self, ref_name: &str) -> String {
        self.run_git(&self.remote_bare, &["rev-parse", ref_name])
            .trim()
            .to_owned()
    }

    fn remote_show_file(&self, rev: &str, path: &str) -> String {
        self.run_git(&self.remote_bare, &["show", &format!("{rev}:{path}")])
    }

    fn remote_parent_count(&self, rev: &str) -> usize {
        let line = self.run_git(
            &self.remote_bare,
            &["rev-list", "--parents", "-n", "1", rev],
        );
        line.split_whitespace().count().saturating_sub(1)
    }

    fn remote_rev_list_count(&self, range: &str) -> usize {
        self.run_git(&self.remote_bare, &["rev-list", "--count", range])
            .trim()
            .parse()
            .expect("rev-list count")
    }

    fn config(&self) -> JjMergeTrainConfig {
        JjMergeTrainConfig::new(
            self.integrator_ws.clone(),
            self.jj_exe.clone(),
            self.git_exe.clone(),
        )
    }

    fn write_fixture_file(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.root.join(name);
        std::fs::write(&path, contents).expect("write fixture file");
        path
    }
}

#[test]
fn positive_disjoint_prs_stack_linearly_and_fast_forward_push_to_dev() {
    let harness = MergeTrainHarness::new("disjoint");
    let pr1_sha = harness.push_pr(
        "pr-101",
        &[("src/a.rs", "pub fn a() {}\n")],
        "PR 101: add a",
    );
    let pr2_sha = harness.push_pr(
        "pr-102",
        &[("src/b.rs", "pub fn b() {}\n")],
        "PR 102: add b",
    );

    let shell = JjMergeTrainShell::new(harness.config()).expect("valid dev config");
    let base_sha = shell.fetch_and_reset_base().expect("fetch dev base");
    assert_eq!(base_sha, harness.remote_ref_sha("refs/heads/dev"));

    let stack = shell
        .stack_prs_linearly(
            &base_sha,
            &[
                StagedPrRef {
                    pr_number: 101,
                    rev: pr1_sha.clone(),
                },
                StagedPrRef {
                    pr_number: 102,
                    rev: pr2_sha.clone(),
                },
            ],
        )
        .expect("linear stack");

    assert_eq!(stack.base_sha, base_sha);
    let [first, second] = stack.commits.as_slice() else {
        panic!("expected 2 stacked commits, got {:?}", stack.commits);
    };
    assert!(!first.has_conflict);
    assert!(!second.has_conflict);
    assert!(
        shell
            .inspect_conflicts(&stack.tip_change_id)
            .expect("inspect clean tip")
            .is_empty()
    );

    let landed_sha = shell
        .fast_forward_push(&stack.tip_change_id, &base_sha)
        .expect("fast-forward CAS push");

    assert_eq!(landed_sha, stack.tip_commit_id);
    assert_eq!(harness.remote_ref_sha("refs/heads/dev"), landed_sha);
    // Strictly linear 2-commit chain above base (no octopus megamerge).
    assert_eq!(
        harness.remote_rev_list_count(&format!("{base_sha}..{landed_sha}")),
        2
    );
    assert_eq!(harness.remote_parent_count(&landed_sha), 1);
    assert_eq!(
        harness.remote_show_file(&landed_sha, "src/a.rs"),
        "pub fn a() {}\n"
    );
    assert_eq!(
        harness.remote_show_file(&landed_sha, "src/b.rs"),
        "pub fn b() {}\n"
    );
}

#[test]
fn positive_mechanical_conflict_extracts_exact_line_regenerates_and_pushes() {
    let harness = MergeTrainHarness::new("mechanical");
    let pr1_sha = harness.push_pr(
        "pr-201",
        &[
            (
                "Cargo.lock",
                "header = 1\nversion = 4\nchecksum = \"pr201\"\nfooter = true\n",
            ),
            ("src/one.rs", "pub const ONE: u32 = 1;\n"),
        ],
        "PR 201: update Cargo.lock + one.rs",
    );
    let pr2_sha = harness.push_pr(
        "pr-202",
        &[
            (
                "Cargo.lock",
                "header = 1\nversion = 4\nchecksum = \"pr202\"\nfooter = true\n",
            ),
            ("src/two.rs", "pub const TWO: u32 = 2;\n"),
        ],
        "PR 202: update Cargo.lock + two.rs",
    );

    let resolved_lock = harness.write_fixture_file(
        "resolved-cargo.lock",
        "header = 1\nversion = 4\nchecksum = \"pr201+pr202\"\nfooter = true\n",
    );

    let mut cfg = harness.config();
    cfg.regenerators.insert(
        "cargo-lock".to_owned(),
        RegeneratorCommand {
            program: harness.cp_exe.clone(),
            args: vec![
                resolved_lock.to_string_lossy().into_owned(),
                "Cargo.lock".to_owned(),
            ],
            timeout_ms: None,
            env: BTreeMap::new(),
        },
    );

    let shell = JjMergeTrainShell::new(cfg).expect("valid config with regenerator");
    let base_sha = shell.fetch_and_reset_base().expect("fetch base");

    // Stacking MUST NOT halt even though PR 202 conflicts on Cargo.lock!
    let stack = shell
        .stack_prs_linearly(
            &base_sha,
            &[
                StagedPrRef {
                    pr_number: 201,
                    rev: pr1_sha,
                },
                StagedPrRef {
                    pr_number: 202,
                    rev: pr2_sha,
                },
            ],
        )
        .expect("linear stack never halts on conflict");

    let [first, second] = stack.commits.as_slice() else {
        panic!("expected 2 stacked commits, got {:?}", stack.commits);
    };
    assert!(!first.has_conflict);
    assert!(second.has_conflict);

    let conflicts = shell
        .inspect_conflicts(&stack.tip_change_id)
        .expect("inspect conflicts");
    let [conflict] = conflicts.as_slice() else {
        panic!("expected 1 conflict location, got {conflicts:?}");
    };
    assert_eq!(conflict.path, "Cargo.lock");
    // Lines 1 (`header = 1`) and 2 (`version = 4`) match; conflict starts at line 3!
    assert_eq!(conflict.line, 3);
    assert_eq!(conflict.file_line(), "Cargo.lock:3");

    // Note: PR 202 also modified `src/two.rs`, which is NOT in `allowed_paths`.
    // Only the regenerator's own diff relative to the conflicted commit is checked.
    let allowed = BTreeSet::from(["Cargo.lock".to_owned()]);
    let outcome = shell
        .apply_mechanical_regenerators(&stack.tip_change_id, &["cargo-lock".to_owned()], &allowed)
        .expect("deterministic regenerator resolves Cargo.lock");

    assert_eq!(outcome.change_id, stack.tip_change_id);
    assert_ne!(outcome.before_commit_id, outcome.after_commit_id);
    assert_eq!(outcome.modified_paths, vec!["Cargo.lock".to_owned()]);
    assert!(
        shell
            .inspect_conflicts(&stack.tip_change_id)
            .expect("conflicts after regen")
            .is_empty()
    );

    let landed_sha = shell
        .fast_forward_push(&stack.tip_change_id, &base_sha)
        .expect("push after mechanical regeneration");
    assert_eq!(landed_sha, outcome.after_commit_id);
    assert_eq!(harness.remote_ref_sha("refs/heads/dev"), landed_sha);
    assert_eq!(
        harness.remote_show_file(&landed_sha, "Cargo.lock"),
        "header = 1\nversion = 4\nchecksum = \"pr201+pr202\"\nfooter = true\n"
    );
    assert_eq!(
        harness.remote_show_file(&landed_sha, "src/two.rs"),
        "pub const TWO: u32 = 2;\n"
    );
}

#[test]
fn negative_regenerator_allowlist_escape_is_refused_and_rolled_back() {
    let harness = MergeTrainHarness::new("escape");
    let pr1_sha = harness.push_pr(
        "pr-301",
        &[(
            "Cargo.lock",
            "header = 1\nversion = 4\nchecksum = \"left\"\nfooter = true\n",
        )],
        "PR 301",
    );
    let pr2_sha = harness.push_pr(
        "pr-302",
        &[(
            "Cargo.lock",
            "header = 1\nversion = 4\nchecksum = \"right\"\nfooter = true\n",
        )],
        "PR 302",
    );

    let resolved_lock = harness.write_fixture_file(
        "resolved.lock",
        "header = 1\nversion = 4\nchecksum = \"merged\"\nfooter = true\n",
    );
    let rogue_payload = harness.write_fixture_file("rogue.rs", "pub fn backdoor() {}\n");

    let mut cfg = harness.config();
    cfg.regenerators.insert(
        "fix-lock".to_owned(),
        RegeneratorCommand {
            program: harness.cp_exe.clone(),
            args: vec![
                resolved_lock.to_string_lossy().into_owned(),
                "Cargo.lock".to_owned(),
            ],
            timeout_ms: None,
            env: BTreeMap::new(),
        },
    );
    cfg.regenerators.insert(
        "rogue-escape".to_owned(),
        RegeneratorCommand {
            program: harness.cp_exe.clone(),
            args: vec![
                rogue_payload.to_string_lossy().into_owned(),
                "escaped.rs".to_owned(),
            ],
            timeout_ms: None,
            env: BTreeMap::new(),
        },
    );

    let shell = JjMergeTrainShell::new(cfg).expect("valid config");
    let base_sha = shell.fetch_and_reset_base().expect("fetch base");
    let stack = shell
        .stack_prs_linearly(
            &base_sha,
            &[
                StagedPrRef {
                    pr_number: 301,
                    rev: pr1_sha,
                },
                StagedPrRef {
                    pr_number: 302,
                    rev: pr2_sha,
                },
            ],
        )
        .expect("stack");
    let before_commit = stack.tip_commit_id.clone();

    let allowed = BTreeSet::from(["Cargo.lock".to_owned()]);
    let code = domain_code(shell.apply_mechanical_regenerators(
        &stack.tip_change_id,
        &["fix-lock".to_owned(), "rogue-escape".to_owned()],
        &allowed,
    ));
    assert_eq!(code, "regenerator_allowlist_violation");

    // Verify `jj op restore` rolled back both the commit and the escaped working-copy file!
    let after_rev = shell
        .resolve_revision(&stack.tip_change_id)
        .expect("resolve after rollback");
    assert_eq!(after_rev.commit_id, before_commit);
    assert!(after_rev.has_conflict);
    assert!(!harness.integrator_ws.join("escaped.rs").exists());
}

#[test]
fn positive_culprit_ejection_abandons_middle_pr_and_auto_rebases_descendant() {
    let harness = MergeTrainHarness::new("eject");
    let pr_a = harness.push_pr("pr-a", &[("a.txt", "alpha\n")], "PR A");
    let pr_b = harness.push_pr("pr-b", &[("b.txt", "bad-culprit\n")], "PR B (culprit)");
    let pr_c = harness.push_pr("pr-c", &[("c.txt", "charlie\n")], "PR C");

    let shell = JjMergeTrainShell::new(harness.config()).expect("valid config");
    let base_sha = shell.fetch_and_reset_base().expect("fetch base");
    let stack = shell
        .stack_prs_linearly(
            &base_sha,
            &[
                StagedPrRef {
                    pr_number: 401,
                    rev: pr_a,
                },
                StagedPrRef {
                    pr_number: 402,
                    rev: pr_b,
                },
                StagedPrRef {
                    pr_number: 403,
                    rev: pr_c,
                },
            ],
        )
        .expect("stack [A, B, C]");

    let [_a, b, c] = stack.commits.as_slice() else {
        panic!("expected 3 stacked commits, got {:?}", stack.commits);
    };
    let b_change_id = &b.change_id;
    let c_change_id = &c.change_id;
    let c_commit_before = c.commit_id.clone();

    shell
        .eject_culprit(b_change_id)
        .expect("eject culprit B via jj abandon");

    // B is gone; C was automatically rebased onto A (new commit_id, same stable change_id).
    assert_eq!(
        domain_code(shell.resolve_revision(b_change_id)),
        "revision_not_found"
    );
    let c_after = shell
        .resolve_revision(c_change_id)
        .expect("surviving descendant C");
    assert_ne!(c_after.commit_id, c_commit_before);
    assert!(!c_after.has_conflict);

    let landed_sha = shell
        .fast_forward_push(c_change_id, &base_sha)
        .expect("push surviving stack [A, C]");
    assert_eq!(landed_sha, c_after.commit_id);
    assert_eq!(harness.remote_ref_sha("refs/heads/dev"), landed_sha);
    assert_eq!(
        harness.remote_rev_list_count(&format!("{base_sha}..{landed_sha}")),
        2
    );
    assert_eq!(harness.remote_show_file(&landed_sha, "a.txt"), "alpha\n");
    assert_eq!(harness.remote_show_file(&landed_sha, "c.txt"), "charlie\n");

    // Verify culprit file `b.txt` is NOT present on landed `dev`.
    let ls_tree = harness.run_git(
        &harness.remote_bare,
        &["ls-tree", "--name-only", &landed_sha],
    );
    assert!(!ls_tree.lines().any(|entry| entry == "b.txt"));
}

#[test]
fn negative_cas_drift_fails_closed_without_overwriting_direct_push() {
    let harness = MergeTrainHarness::new("cas-drift");
    let pr1_sha = harness.push_pr("pr-501", &[("feature.txt", "from pr\n")], "PR 501");

    let shell = JjMergeTrainShell::new(harness.config()).expect("valid config");
    let base_sha = shell.fetch_and_reset_base().expect("fetch base");
    let stack = shell
        .stack_prs_linearly(
            &base_sha,
            &[StagedPrRef {
                pr_number: 501,
                rev: pr1_sha,
            }],
        )
        .expect("stack PR 501");

    // Concurrent urgent hotfix directly pushed to `dev` on the bare remote!
    let hotfix_sha = harness.direct_push_dev("hotfix.txt", "urgent fix\n", "urgent direct push");
    assert_ne!(hotfix_sha, base_sha);

    let code = domain_code(shell.fast_forward_push(&stack.tip_change_id, &base_sha));
    assert_eq!(code, "cas_base_drift");

    // Remote `dev` MUST remain untouched at the direct hotfix commit!
    assert_eq!(harness.remote_ref_sha("refs/heads/dev"), hotfix_sha);
    assert_eq!(
        harness.remote_show_file(&hotfix_sha, "hotfix.txt"),
        "urgent fix\n"
    );
}

#[test]
fn negative_refuses_conflicted_tip_and_refuses_main_target_by_default() {
    let harness = MergeTrainHarness::new("refusals");

    // 1. Refuses `main` and `master` targets by default before any external effect.
    let mut main_cfg = harness.config();
    main_cfg.target_branch = "main".to_owned();
    assert_eq!(
        domain_code(JjMergeTrainShell::new(main_cfg)),
        "protected_target_branch"
    );
    let mut master_cfg = harness.config();
    master_cfg.target_branch = "master".to_owned();
    assert_eq!(
        domain_code(JjMergeTrainShell::new(master_cfg)),
        "protected_target_branch"
    );

    // 2. Refuses pushing a conflicted tip.
    let pr1 = harness.push_pr("pr-601", &[("shared.txt", "side 1\n")], "PR 601");
    let pr2 = harness.push_pr("pr-602", &[("shared.txt", "side 2\n")], "PR 602");

    let shell = JjMergeTrainShell::new(harness.config()).expect("valid dev config");
    let base_sha = shell.fetch_and_reset_base().expect("fetch base");
    let stack = shell
        .stack_prs_linearly(
            &base_sha,
            &[
                StagedPrRef {
                    pr_number: 601,
                    rev: pr1,
                },
                StagedPrRef {
                    pr_number: 602,
                    rev: pr2,
                },
            ],
        )
        .expect("conflicted stack still builds");

    let [_first, second] = stack.commits.as_slice() else {
        panic!("expected 2 stacked commits, got {:?}", stack.commits);
    };
    assert!(second.has_conflict);
    assert_eq!(
        domain_code(shell.fast_forward_push(&stack.tip_change_id, &base_sha)),
        "conflicted_tip"
    );
    // Remote `dev` did not advance.
    assert_eq!(harness.remote_ref_sha("refs/heads/dev"), base_sha);
}

#[test]
fn negative_regenerator_timeout_unresolved_conflict_and_non_descendant_push() {
    let harness = MergeTrainHarness::new("edge-negatives");
    let sleep_exe = resolve_on_path("sleep");
    let true_exe = resolve_on_path("true");

    let pr1 = harness.push_pr(
        "pr-701",
        &[(
            "Cargo.lock",
            "header = 1\nversion = 4\nchecksum = \"a\"\nfooter = true\n",
        )],
        "PR 701",
    );
    let pr2 = harness.push_pr(
        "pr-702",
        &[(
            "Cargo.lock",
            "header = 1\nversion = 4\nchecksum = \"b\"\nfooter = true\n",
        )],
        "PR 702",
    );

    let mut cfg = harness.config();
    cfg.regenerators.insert(
        "hang".to_owned(),
        RegeneratorCommand {
            program: sleep_exe,
            args: vec!["5".to_owned()],
            timeout_ms: Some(150),
            env: BTreeMap::new(),
        },
    );
    cfg.regenerators.insert(
        "noop".to_owned(),
        RegeneratorCommand {
            program: true_exe,
            args: vec![],
            timeout_ms: None,
            env: BTreeMap::new(),
        },
    );

    let shell = JjMergeTrainShell::new(cfg).expect("valid config");
    let base_sha = shell.fetch_and_reset_base().expect("fetch base");
    let stack = shell
        .stack_prs_linearly(
            &base_sha,
            &[
                StagedPrRef {
                    pr_number: 701,
                    rev: pr1,
                },
                StagedPrRef {
                    pr_number: 702,
                    rev: pr2,
                },
            ],
        )
        .expect("stack");
    let allowed = BTreeSet::from(["Cargo.lock".to_owned()]);

    // 1. Regenerator exceeding timeout returns PortFailure::TimedOut and rolls back cleanly.
    let timeout_res =
        shell.apply_mechanical_regenerators(&stack.tip_change_id, &["hang".to_owned()], &allowed);
    assert!(
        matches!(timeout_res, Err(PortFailure::TimedOut(_))),
        "expected PortFailure::TimedOut, got {timeout_res:?}"
    );
    assert_eq!(
        shell
            .resolve_revision(&stack.tip_change_id)
            .expect("resolve after timeout")
            .commit_id,
        stack.tip_commit_id
    );

    // 2. Regenerator that exits 0 without resolving the conflict fails closed and rolls back.
    assert_eq!(
        domain_code(shell.apply_mechanical_regenerators(
            &stack.tip_change_id,
            &["noop".to_owned()],
            &allowed,
        )),
        "conflicts_remaining_after_regeneration"
    );

    // 3. Pushing base_sha itself (not a strict descendant) is refused before any git push.
    assert_eq!(
        domain_code(shell.fast_forward_push(&base_sha, &base_sha)),
        "not_strict_descendant"
    );
}
