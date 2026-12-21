//! Unit tests for the active speculative bisecting merge-train driver.

use std::collections::{BTreeMap, BTreeSet};

/// `(base_revision, candidate_ids, jj_changes)` for one materialized stack.
type MaterializedStack = (
    kiln_types::ContentId,
    Vec<kiln_types::CandidateId>,
    Vec<String>,
);

#[derive(Debug)]
struct ScriptedTrainPort {
    /// Culprit candidate IDs whose presence in any stack causes `GateFailed`.
    failing_candidates: std::sync::Mutex<BTreeSet<String>>,
    /// Materialized stacks: `stack_identity -> (base_revision, candidate_ids, jj_changes)`.
    materialized: std::sync::Mutex<BTreeMap<kiln_types::ContentId, MaterializedStack>>,
    /// Launched gates: `stack_identity -> candidate_ids`.
    launched: std::sync::Mutex<BTreeMap<kiln_types::ContentId, Vec<kiln_types::CandidateId>>>,
    /// Landed candidate batches in chronological order.
    landed: std::sync::Mutex<Vec<Vec<kiln_types::CandidateId>>>,
    /// Aborted stack identities with reason.
    aborted: std::sync::Mutex<
        Vec<(
            kiln_types::ContentId,
            kiln_ci_core::speculative_train::AbortReason,
        )>,
    >,
    land_counter: std::sync::atomic::AtomicU64,
}

impl ScriptedTrainPort {
    fn new(failing_candidates: &[&str]) -> Self {
        Self {
            failing_candidates: std::sync::Mutex::new(
                failing_candidates
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
            ),
            materialized: std::sync::Mutex::new(BTreeMap::new()),
            launched: std::sync::Mutex::new(BTreeMap::new()),
            landed: std::sync::Mutex::new(Vec::new()),
            aborted: std::sync::Mutex::new(Vec::new()),
            land_counter: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn landed_batches(&self) -> Vec<Vec<kiln_types::CandidateId>> {
        self.landed
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn aborted_count(&self) -> usize {
        self.aborted.lock().map(|guard| guard.len()).unwrap_or(0)
    }

    fn launched_count(&self) -> usize {
        self.launched.lock().map(|guard| guard.len()).unwrap_or(0)
    }
}

impl super::SpeculativeTrainPort for ScriptedTrainPort {
    fn materialize_branchfs_stack(
        &self,
        stack_identity: &kiln_types::ContentId,
        base_revision: &kiln_types::ContentId,
        candidates: &[kiln_types::CandidateId],
        jj_changes: &[String],
        _generation: u64,
    ) -> Result<(), String> {
        let mut guard = self
            .materialized
            .lock()
            .map_err(|_| "materialized lock poisoned".to_owned())?;
        guard.insert(
            stack_identity.clone(),
            (
                base_revision.clone(),
                candidates.to_vec(),
                jj_changes.to_vec(),
            ),
        );
        Ok(())
    }

    fn launch_speculative_gate(
        &self,
        stack_identity: &kiln_types::ContentId,
        candidates: &[kiln_types::CandidateId],
        _generation: u64,
    ) -> Result<(), String> {
        let mut guard = self
            .launched
            .lock()
            .map_err(|_| "launched lock poisoned".to_owned())?;
        guard.insert(stack_identity.clone(), candidates.to_vec());
        Ok(())
    }

    fn poll_speculative_gate(
        &self,
        stack_identity: &kiln_types::ContentId,
    ) -> Result<super::SpeculativeGateOutcome, String> {
        let launched = self
            .launched
            .lock()
            .map_err(|_| "launched lock poisoned".to_owned())?;
        let Some(candidates) = launched.get(stack_identity) else {
            return Ok(super::SpeculativeGateOutcome::Pending);
        };
        let failing = self
            .failing_candidates
            .lock()
            .map_err(|_| "failing_candidates lock poisoned".to_owned())?;
        if candidates
            .iter()
            .any(|cand| failing.contains(cand.as_str()))
        {
            Ok(super::SpeculativeGateOutcome::Failed {
                gate_id: "cargo-test".to_owned(),
            })
        } else {
            Ok(super::SpeculativeGateOutcome::Passed)
        }
    }

    fn land_jj_prefix(
        &self,
        _stack_identity: &kiln_types::ContentId,
        _base_revision: &kiln_types::ContentId,
        candidates: &[kiln_types::CandidateId],
        _jj_changes: &[String],
    ) -> Result<kiln_types::ContentId, String> {
        let seq = self
            .land_counter
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            .saturating_add(1);
        self.landed
            .lock()
            .map_err(|_| "landed lock poisoned".to_owned())?
            .push(candidates.to_vec());
        let digest = blake3::hash(format!("landed-rev-{seq}").as_bytes());
        kiln_types::ContentId::from_blake3_hex(digest.to_hex().to_string())
            .map_err(|error| error.message)
    }

    fn abort_branchfs_stack(
        &self,
        stack_identity: &kiln_types::ContentId,
        reason: kiln_ci_core::speculative_train::AbortReason,
    ) -> Result<(), String> {
        self.aborted
            .lock()
            .map_err(|_| "aborted lock poisoned".to_owned())?
            .push((stack_identity.clone(), reason));
        Ok(())
    }
}

use crate::base::test_content_id as content_id;

fn make_candidate(
    name: &str,
    snap_char: char,
) -> Result<kiln_ci_core::speculative_train::TrainCandidate, String> {
    let candidate_id = kiln_types::CandidateId::new(name).map_err(|error| error.message)?;
    Ok(kiln_ci_core::speculative_train::TrainCandidate {
        candidate_id,
        jj_change_id: format!("jj-{name}"),
        source_snapshot: content_id(snap_char)?,
        affected_targets: BTreeSet::from(["kiln-fleet".to_owned()]),
    })
}

#[test]
fn speculative_batching_forms_stacks_and_lands_passing_batch() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let store = std::sync::Arc::new(super::MergeTrainStore::open(
        &dir.path().join("fleet.sqlite"),
    )?);
    let port = std::sync::Arc::new(ScriptedTrainPort::new(&[]));
    let mut driver = super::MergeTrainDriver::new(
        std::sync::Arc::clone(&store),
        std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
        Vec::new(),
    );

    let c0 = make_candidate("c0", '1')?;
    let c1 = make_candidate("c1", '2')?;
    let c2 = make_candidate("c2", '3')?;
    for (idx, cand) in [c0.clone(), c1.clone(), c2.clone()].into_iter().enumerate() {
        let rep = driver.enqueue_candidate(cand, 1_000 + idx as u64 * 100)?;
        assert_eq!(rep.materialized_stacks.len(), 1);
        assert_eq!(rep.gates_launched.len(), 1);
    }

    let step_report = driver.step(2_000)?;
    assert_eq!(
        step_report.landed_prefixes,
        vec![vec![
            c0.candidate_id.clone(),
            c1.candidate_id.clone(),
            c2.candidate_id.clone(),
        ]]
    );
    assert_eq!(port.landed_batches(), step_report.landed_prefixes);
    let final_spec = store.load_speculative_state()?;
    assert_eq!(
        final_spec.phase,
        kiln_ci_core::speculative_train::TrainPhase::Idle
    );
    assert!(final_spec.slots.is_empty());
    Ok(())
}

#[test]
// r[verify kiln.fleet.merge_train.speculative_driver]
fn culprit_candidate_is_bisected_landing_prefix_and_respeculating_suffix() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let store = std::sync::Arc::new(super::MergeTrainStore::open(
        &dir.path().join("fleet.sqlite"),
    )?);
    let port = std::sync::Arc::new(ScriptedTrainPort::new(&["c1"]));
    let mut driver = super::MergeTrainDriver::new(
        std::sync::Arc::clone(&store),
        std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
        Vec::new(),
    );

    let initial_base = store.load_speculative_state()?.base_revision;
    let c0 = make_candidate("c0", '1')?;
    let c1 = make_candidate("c1", '2')?;
    let c2 = make_candidate("c2", '3')?;
    for (idx, cand) in [c0.clone(), c1.clone(), c2.clone()].into_iter().enumerate() {
        driver.enqueue_candidate(cand, 1_000 + idx as u64 * 100)?;
    }

    let report = driver.step(2_000)?;
    assert!(
        !report.bisect_probes_scheduled.is_empty(),
        "failing tip [c0, c1, c2] must execute BisectPlan binary search"
    );
    assert_eq!(
        report.evicted_candidates,
        vec![(
            c1.candidate_id.clone(),
            kiln_ci_core::speculative_train::EvictionReason::IsolatedByBisect,
        )]
    );
    assert_eq!(
        report.landed_prefixes,
        vec![vec![c0.candidate_id.clone()], vec![c2.candidate_id.clone()],]
    );
    assert_eq!(port.landed_batches(), report.landed_prefixes);
    assert!(port.aborted_count() >= 2);
    let final_spec = store.load_speculative_state()?;
    assert_eq!(
        final_spec.phase,
        kiln_ci_core::speculative_train::TrainPhase::Idle
    );
    assert!(final_spec.slots.is_empty());
    assert_ne!(final_spec.base_revision, initial_base);
    Ok(())
}

#[test]
fn step_syncs_merge_train_entries_into_speculative_train_and_persists_across_reopen()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let fleet_db = dir.path().join("fleet.sqlite");
    let store = std::sync::Arc::new(super::MergeTrainStore::open(&fleet_db)?);

    store
        .apply(
            kiln_review_core::merge_train::MergeTrainCommand::Enqueue {
                pr_number: 101,
                repository: "OnixResearch/kiln".to_owned(),
                target_branch: "dev".to_owned(),
                head_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                change_id: Some("kzvqplmx".to_owned()),
                author: "alice".to_owned(),
                reviewed: true,
                last_green_ms: Some(9_000),
                enqueued_at_ms: 10_000,
            },
            10_000,
        )
        .map_err(|error| error.to_string())?;

    let port = std::sync::Arc::new(ScriptedTrainPort::new(&[]));
    let mut driver = super::MergeTrainDriver::new(
        std::sync::Arc::clone(&store),
        std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
        Vec::new(),
    );
    let report = driver.step(11_000)?;
    assert_eq!(report.speculative_synced, 1);
    assert_eq!(port.launched_count(), 1);
    let pr101 = kiln_types::CandidateId::new("pr-101").map_err(|error| error.message)?;
    assert_eq!(report.landed_prefixes, vec![vec![pr101]]);
    drop(driver);
    drop(store);

    let reopened = super::MergeTrainStore::open(&fleet_db)?;
    let mt_status = reopened.status()?;
    assert!(mt_status.queue.is_empty());
    let spec_state = reopened.load_speculative_state()?;
    assert_eq!(
        spec_state.phase,
        kiln_ci_core::speculative_train::TrainPhase::Idle
    );
    Ok(())
}

#[test]
fn background_driver_advances_train_and_shuts_down_cleanly() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let store = std::sync::Arc::new(super::MergeTrainStore::open(
        &dir.path().join("fleet.sqlite"),
    )?);
    let port = std::sync::Arc::new(ScriptedTrainPort::new(&[]));
    let mut driver = super::MergeTrainDriver::new(
        std::sync::Arc::clone(&store),
        std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
        Vec::new(),
    );
    let c0 = make_candidate("bg-0", '5')?;
    driver.enqueue_candidate(c0.clone(), 1_000)?;

    let handle = super::MergeTrainBackgroundHandle::spawn(driver, 15, || 2_000)?;
    for _ in 0..50 {
        if !port.landed_batches().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    handle.shutdown()?;
    assert_eq!(port.landed_batches(), vec![vec![c0.candidate_id]]);
    Ok(())
}

fn find_program_in_path(name: &str) -> Result<std::path::PathBuf, String> {
    let path_var =
        std::env::var_os("PATH").ok_or_else(|| format!("PATH not set while locating '{name}'"))?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!("executable '{name}' not found on PATH"))
}

fn write_nu_executable(path: &std::path::Path, body: &str) -> Result<(), String> {
    let nu_bin = find_program_in_path("nu")?;
    let script = format!("#!{}\n{body}", nu_bin.display());
    std::fs::write(path, script).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn make_real_jj_stack_fixture(
    root: &std::path::Path,
) -> Result<
    (
        std::path::PathBuf,
        std::path::PathBuf,
        kiln_types::ContentId,
        String,
        String,
        String,
    ),
    String,
> {
    let jj_bin = find_program_in_path("jj")?;
    let repo_dir = root.join("repo");
    std::fs::create_dir_all(&repo_dir).map_err(|error| error.to_string())?;
    let run_jj = |args: &[&str]| -> Result<String, String> {
        let out = std::process::Command::new(&jj_bin)
            .args(args)
            .current_dir(&repo_dir)
            .output()
            .map_err(|error| format!("failed to run jj {:?}: {error}", args))?;
        if !out.status.success() {
            return Err(format!(
                "jj {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let _ = run_jj(&["git", "init", "--colocate", "."])?;
    let _ = run_jj(&["config", "set", "--repo", "user.name", "Test User"])?;
    let _ = run_jj(&[
        "config",
        "set",
        "--repo",
        "user.email",
        "test@example.invalid",
    ])?;
    std::fs::write(repo_dir.join("base.txt"), "base\n").map_err(|error| error.to_string())?;
    let _ = run_jj(&["commit", "-m", "base"])?;
    let base_commit = run_jj(&["log", "-r", "@-", "--no-graph", "-T", "commit_id"])?;
    let _ = run_jj(&["bookmark", "set", "dev", "-r", &base_commit])?;

    let _ = run_jj(&["new", &base_commit, "-m", "cand-0"])?;
    std::fs::write(repo_dir.join("c0.txt"), "cand0\n").map_err(|error| error.to_string())?;
    let c0_change = run_jj(&["log", "-r", "@", "--no-graph", "-T", "change_id"])?;

    let _ = run_jj(&["new", &base_commit, "-m", "cand-1"])?;
    std::fs::write(repo_dir.join("c1.txt"), "cand1\n").map_err(|error| error.to_string())?;
    let c1_change = run_jj(&["log", "-r", "@", "--no-graph", "-T", "change_id"])?;

    // Return working copy to base so repo_dir itself stays clean at base.
    let _ = run_jj(&["new", &base_commit])?;

    let base_revision = super::content_id_from_ref(&base_commit)?;
    Ok((
        jj_bin,
        repo_dir,
        base_revision,
        base_commit,
        c0_change,
        c1_change,
    ))
}

fn write_fake_branchfs_copy(path: &std::path::Path, create_mount: bool) -> Result<(), String> {
    let body = if create_mount {
        r#"
def --wrapped main [...args] {
    let cmd = ($args | get 0)
    if $cmd == "mount" {
        mut base = ""
        mut mountpoint = ""
        mut socket = ""
        mut idx = 0
        while $idx < ($args | length) {
            let arg = ($args | get $idx)
            if $arg == "--base" {
                $base = ($args | get ($idx + 1))
                $idx = ($idx + 2)
            } else if $arg == "--mountpoint" {
                $mountpoint = ($args | get ($idx + 1))
                $idx = ($idx + 2)
            } else if $arg == "--socket" {
                $socket = ($args | get ($idx + 1))
                $idx = ($idx + 2)
            } else {
                $idx = ($idx + 1)
            }
        }
        mkdir ($mountpoint | path dirname)
        mkdir ($socket | path dirname)
        if ($mountpoint | path exists) {
            rm -rf $mountpoint
        }
        cp -r $base $mountpoint
        "mounted" | save -f $socket
    } else if $cmd == "unmount" {
        mut socket = ""
        mut idx = 0
        while $idx < ($args | length) {
            if ($args | get $idx) == "--socket" {
                $socket = ($args | get ($idx + 1))
                $idx = ($idx + 2)
            } else {
                $idx = ($idx + 1)
            }
        }
        if ($socket | path exists) {
            rm -f $socket
        }
    }
}
"#
    } else {
        r#"
def --wrapped main [...args] {
    # Intentionally succeed without creating mountpoint to verify fail-closed guard.
}
"#
    };
    write_nu_executable(path, body)
}

fn write_fake_lattice(
    path: &std::path::Path,
    log_path: &std::path::Path,
    sleep_expr: Option<&str>,
    status_str: &str,
    failures: u64,
    exit_code: i32,
) -> Result<(), String> {
    let sleep_stmt = sleep_expr.map_or_else(String::new, |dur| format!("    sleep {dur}\n"));
    let body = format!(
        r#"
def --wrapped main [...args] {{
{sleep_stmt}    let entry = {{ cwd: $env.PWD, args: $args, stack: ($env.KILN_STACK_IDENTITY? | default ""), tested_rev: ($env.KILN_TESTED_REV? | default "") }}
    ($entry | to json --raw) + "\n" | save --append "{log}"
    let summary = {{
        run_id: 42,
        workflow_name: ($args | get 2? | default "unknown"),
        status: "{status_str}",
        node_count: 2,
        steps_run: 2,
        completed: 2,
        failures: {failures},
        cache_hits: 0
    }}
    print ($summary | to json --raw)
    exit {exit_code}
}}
"#,
        log = log_path.display()
    );
    write_nu_executable(path, &body)
}

fn poll_until_done(
    port: &super::SubprocessSpeculativePort,
    stack_identity: &kiln_types::ContentId,
) -> Result<super::SpeculativeGateOutcome, String> {
    use super::SpeculativeTrainPort;
    for _ in 0..100 {
        let outcome = port.poll_speculative_gate(stack_identity)?;
        if outcome != super::SpeculativeGateOutcome::Pending {
            return Ok(outcome);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Err("timed out polling speculative gate".to_owned())
}

#[test]
fn subprocess_port_fails_closed_when_isolated_workspace_absent_and_never_falls_back_to_repo_dir()
-> Result<(), String> {
    use super::SpeculativeTrainPort;

    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let (jj_bin, repo_dir, base_revision, _base_commit, c0_change, _c1_change) =
        make_real_jj_stack_fixture(dir.path())?;
    let state_root = dir.path().join("state");
    let no_mount_branchfs = dir.path().join("no-mount-branchfs.nu");
    write_fake_branchfs_copy(&no_mount_branchfs, false)?;
    let lattice_log = dir.path().join("lattice.log");
    let lattice_bin = dir.path().join("lattice.nu");
    write_fake_lattice(&lattice_bin, &lattice_log, None, "passed", 0, 0)?;

    let port = super::SubprocessSpeculativePort::new(
        jj_bin.clone(),
        no_mount_branchfs,
        repo_dir.clone(),
        state_root.clone(),
    )
    .with_lattice_binary(lattice_bin.clone())
    .with_lattice_workflow("ci-gate");

    let stack_id = content_id('a')?;
    let c0_id = kiln_types::CandidateId::new("c0").map_err(|error| error.message)?;

    let mat_err = port
        .materialize_branchfs_stack(
            &stack_id,
            &base_revision,
            std::slice::from_ref(&c0_id),
            std::slice::from_ref(&c0_change),
            1,
        )
        .expect_err_or_msg("missing mountpoint must fail closed");
    assert!(
        mat_err.contains("speculative_workspace_missing"),
        "expected speculative_workspace_missing, got: {mat_err}"
    );
    assert!(
        !lattice_log.exists(),
        "lattice must never execute when workspace is missing"
    );

    // Launching without materialized receipt must also fail closed (never fall back to repo_dir).
    let launch_err = port
        .launch_speculative_gate(&stack_id, std::slice::from_ref(&c0_id), 1)
        .expect_err_or_msg("launch without materialized workspace must fail closed");
    assert!(
        launch_err.contains("speculative_gate_missing_receipt"),
        "expected speculative_gate_missing_receipt, got: {launch_err}"
    );

    // Even if materialized properly, deleting the mountpoint before launch must fail closed instead of falling back to repo_dir.
    let copy_branchfs = dir.path().join("copy-branchfs.nu");
    write_fake_branchfs_copy(&copy_branchfs, true)?;
    let port_with_mount =
        super::SubprocessSpeculativePort::new(jj_bin, copy_branchfs, repo_dir, state_root.clone())
            .with_lattice_binary(lattice_bin)
            .with_lattice_workflow("ci-gate");
    port_with_mount.materialize_branchfs_stack(
        &stack_id,
        &base_revision,
        std::slice::from_ref(&c0_id),
        std::slice::from_ref(&c0_change),
        1,
    )?;
    let receipt = port_with_mount
        .load_gate_receipt(&stack_id)?
        .ok_or_else(|| "expected persisted receipt".to_owned())?;
    std::fs::remove_dir_all(&receipt.workspace_dir).map_err(|error| error.to_string())?;

    let post_delete_err = port_with_mount
        .launch_speculative_gate(&stack_id, &[c0_id], 1)
        .expect_err_or_msg("deleted mountpoint must fail closed on launch");
    assert!(
        post_delete_err.contains("speculative_workspace_missing"),
        "expected speculative_workspace_missing, got: {post_delete_err}"
    );
    assert!(
        !lattice_log.exists(),
        "lattice must never fall back to running inside repo_dir"
    );
    Ok(())
}

trait ExpectErrHelper<T> {
    fn expect_err_or_msg(self, msg: &str) -> String;
}

impl<T: std::fmt::Debug> ExpectErrHelper<T> for Result<T, String> {
    fn expect_err_or_msg(self, msg: &str) -> String {
        match self {
            Err(err) => err,
            Ok(val) => format!("UNEXPECTED_OK ({msg}): {val:?}"),
        }
    }
}

#[test]
fn subprocess_port_materializes_cumulative_stack_runs_lattice_and_enforces_cas_base_guard()
-> Result<(), String> {
    use super::SpeculativeTrainPort;

    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let (jj_bin, repo_dir, base_revision, base_commit, c0_change, c1_change) =
        make_real_jj_stack_fixture(dir.path())?;
    let state_root = dir.path().join("state");
    let copy_branchfs = dir.path().join("copy-branchfs.nu");
    write_fake_branchfs_copy(&copy_branchfs, true)?;
    let lattice_log = dir.path().join("lattice.log");
    let lattice_bin = dir.path().join("lattice.nu");
    write_fake_lattice(&lattice_bin, &lattice_log, None, "passed", 0, 0)?;

    let port = super::SubprocessSpeculativePort::new(
        jj_bin.clone(),
        copy_branchfs,
        repo_dir.clone(),
        state_root,
    )
    .with_lattice_binary(lattice_bin)
    .with_lattice_workflow("ci-gate");

    let stack_id = content_id('b')?;
    let c0_id = kiln_types::CandidateId::new("c0").map_err(|error| error.message)?;
    let c1_id = kiln_types::CandidateId::new("c1").map_err(|error| error.message)?;
    let candidates = vec![c0_id, c1_id];
    let jj_changes = vec![c0_change, c1_change];

    port.materialize_branchfs_stack(&stack_id, &base_revision, &candidates, &jj_changes, 1)?;
    let receipt = port
        .load_gate_receipt(&stack_id)?
        .ok_or_else(|| "expected materialized receipt".to_owned())?;
    assert_eq!(receipt.base_revision, base_revision);
    assert_eq!(receipt.base_commit_id, base_commit);
    assert_ne!(receipt.tested_rev, base_commit);
    assert!(receipt.workspace_dir.join("c0.txt").is_file());
    assert!(receipt.workspace_dir.join("c1.txt").is_file());
    assert!(
        !repo_dir.join("c0.txt").exists() && !repo_dir.join("c1.txt").exists(),
        "repo_dir working copy must remain isolated"
    );

    // Negative: landing before gate passes must fail closed.
    let pre_gate_err = port
        .land_jj_prefix(&stack_id, &base_revision, &candidates, &jj_changes)
        .expect_err_or_msg("landing before gate passes must fail");
    assert!(
        pre_gate_err.contains("speculative_land_gate_not_passed"),
        "expected speculative_land_gate_not_passed, got: {pre_gate_err}"
    );

    // Run Lattice workflow gate inside isolated workspace.
    port.launch_speculative_gate(&stack_id, &candidates, 1)?;
    let outcome = poll_until_done(&port, &stack_id)?;
    assert_eq!(outcome, super::SpeculativeGateOutcome::Passed);

    let log_text = std::fs::read_to_string(&lattice_log).map_err(|error| error.to_string())?;
    let log_entry: serde_json::Value = serde_json::from_str(log_text.trim())
        .map_err(|error| format!("invalid lattice log json: {error}"))?;
    assert_eq!(
        log_entry.get("cwd").and_then(serde_json::Value::as_str),
        Some(receipt.workspace_dir.to_string_lossy().as_ref())
    );
    assert_eq!(
        log_entry.get("args"),
        Some(&serde_json::json!([
            "run",
            "--allow-local-effects",
            "ci-gate",
            "--output",
            "json"
        ]))
    );
    assert_eq!(
        log_entry
            .get("tested_rev")
            .and_then(serde_json::Value::as_str),
        Some(receipt.tested_rev.as_str())
    );

    let passed_receipt = port
        .load_gate_receipt(&stack_id)?
        .ok_or_else(|| "expected passed receipt".to_owned())?;
    assert!(matches!(
        &passed_receipt.state,
        super::StackGateState::Passed { tested_rev, .. } if tested_rev == &receipt.tested_rev
    ));
    let gate_out = passed_receipt
        .gate_output
        .as_ref()
        .ok_or_else(|| "expected recorded GateRunReceipt".to_owned())?;
    assert_eq!(gate_out.mode, "lattice_workflow");
    assert!(gate_out.lattice_summary.is_some());

    // Negative: CAS base-guard rejects when passing wrong base_revision.
    let wrong_base = content_id('f')?;
    let mismatch_err = port
        .land_jj_prefix(&stack_id, &wrong_base, &candidates, &jj_changes)
        .expect_err_or_msg("mismatched base_revision must fail");
    assert!(
        mismatch_err.contains("speculative_land_receipt_mismatch"),
        "expected speculative_land_receipt_mismatch, got: {mismatch_err}"
    );

    // Negative: CAS tested_rev mismatch check (tamper Passed.tested_rev on disk).
    let mut tampered = passed_receipt.clone();
    tampered.state = super::StackGateState::Passed {
        tested_rev: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_owned(),
        completed_ms: 999,
    };
    super::persist_receipt_atomic(&port.receipt_path(&stack_id), &tampered)?;
    let tampered_err = port
        .land_jj_prefix(&stack_id, &base_revision, &candidates, &jj_changes)
        .expect_err_or_msg("tested_rev mismatch must fail closed");
    assert!(
        tampered_err.contains("speculative_land_tested_rev_mismatch"),
        "expected speculative_land_tested_rev_mismatch, got: {tampered_err}"
    );
    // Restore valid passing receipt.
    super::persist_receipt_atomic(&port.receipt_path(&stack_id), &passed_receipt)?;

    // Negative: CAS base-guard rejects when live bookmark drifted in repo_dir.
    let drift_out = std::process::Command::new(&jj_bin)
        .args(["new", &base_commit, "-m", "concurrent-drift"])
        .current_dir(&repo_dir)
        .output()
        .map_err(|error| error.to_string())?;
    assert!(drift_out.status.success());
    let drift_commit_out = std::process::Command::new(&jj_bin)
        .args(["log", "-r", "@", "--no-graph", "-T", "commit_id"])
        .current_dir(&repo_dir)
        .output()
        .map_err(|error| error.to_string())?;
    let drifted_rev = String::from_utf8_lossy(&drift_commit_out.stdout)
        .trim()
        .to_owned();
    let move_bm = std::process::Command::new(&jj_bin)
        .args(["bookmark", "set", "dev", "-r", &drifted_rev])
        .current_dir(&repo_dir)
        .output()
        .map_err(|error| error.to_string())?;
    assert!(move_bm.status.success());

    let drift_err = port
        .land_jj_prefix(&stack_id, &base_revision, &candidates, &jj_changes)
        .expect_err_or_msg("drifted target bookmark must reject land");
    assert!(
        drift_err.contains("speculative_land_base_drifted"),
        "expected speculative_land_base_drifted, got: {drift_err}"
    );

    // Move bookmark back to base_commit and land atomically to tested_rev.
    let restore_bm = std::process::Command::new(&jj_bin)
        .args([
            "bookmark",
            "set",
            "dev",
            "--allow-backwards",
            "-r",
            &base_commit,
        ])
        .current_dir(&repo_dir)
        .output()
        .map_err(|error| error.to_string())?;
    assert!(restore_bm.status.success());

    let new_base = port.land_jj_prefix(&stack_id, &base_revision, &candidates, &jj_changes)?;
    assert_eq!(new_base, super::content_id_from_ref(&receipt.tested_rev)?);
    let dev_commit_out = std::process::Command::new(&jj_bin)
        .args(["log", "-r", "dev", "--no-graph", "-T", "commit_id"])
        .current_dir(&repo_dir)
        .output()
        .map_err(|error| error.to_string())?;
    let dev_commit = String::from_utf8_lossy(&dev_commit_out.stdout)
        .trim()
        .to_owned();
    assert_eq!(dev_commit, receipt.tested_rev);
    Ok(())
}

#[test]
fn subprocess_port_recovers_durable_outcomes_and_fails_closed_running_on_restart()
-> Result<(), String> {
    use super::SpeculativeTrainPort;

    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let (jj_bin, repo_dir, base_revision, _base_commit, c0_change, _c1_change) =
        make_real_jj_stack_fixture(dir.path())?;
    let state_root = dir.path().join("state");
    let copy_branchfs = dir.path().join("copy-branchfs.nu");
    write_fake_branchfs_copy(&copy_branchfs, true)?;
    let lattice_log = dir.path().join("lattice.log");
    let lattice_bin = dir.path().join("lattice.nu");
    write_fake_lattice(&lattice_bin, &lattice_log, None, "passed", 0, 0)?;

    let port1 = super::SubprocessSpeculativePort::new(
        jj_bin.clone(),
        copy_branchfs.clone(),
        repo_dir.clone(),
        state_root.clone(),
    )
    .with_lattice_binary(lattice_bin.clone())
    .with_lattice_workflow("ci-gate");

    let stack_passed = content_id('c')?;
    let c0_id = kiln_types::CandidateId::new("c0").map_err(|error| error.message)?;
    let candidates = vec![c0_id.clone()];
    let jj_changes = vec![c0_change.clone()];

    port1.materialize_branchfs_stack(&stack_passed, &base_revision, &candidates, &jj_changes, 1)?;
    port1.launch_speculative_gate(&stack_passed, &candidates, 1)?;
    assert_eq!(
        poll_until_done(&port1, &stack_passed)?,
        super::SpeculativeGateOutcome::Passed
    );

    // Materialize a second stack and simulate an abrupt process restart while Running.
    let stack_running = content_id('d')?;
    port1.materialize_branchfs_stack(
        &stack_running,
        &base_revision,
        &candidates,
        &jj_changes,
        2,
    )?;
    let mut interrupted_receipt = port1
        .load_gate_receipt(&stack_running)?
        .ok_or_else(|| "expected receipt for stack_running".to_owned())?;
    interrupted_receipt.state = super::StackGateState::Running {
        pid: 999_999_999,
        worker_instance_id: "crashed-port-instance".to_owned(),
        started_ms: 1_000,
        tested_rev: interrupted_receipt.tested_rev.clone(),
    };
    super::persist_receipt_atomic(&port1.receipt_path(&stack_running), &interrupted_receipt)?;
    drop(port1);

    // Fresh port instance simulates process restart pointing at the same state_root.
    let port2 = super::SubprocessSpeculativePort::new(jj_bin, copy_branchfs, repo_dir, state_root)
        .with_lattice_binary(lattice_bin)
        .with_lattice_workflow("ci-gate");

    // Persisted Passed recovers as Passed and can land cleanly.
    assert_eq!(
        port2.poll_speculative_gate(&stack_passed)?,
        super::SpeculativeGateOutcome::Passed
    );
    let _landed = port2.land_jj_prefix(&stack_passed, &base_revision, &candidates, &jj_changes)?;

    // Persisted Running from dead/restarted worker fails closed instead of hanging in Pending.
    let recovered = port2.poll_speculative_gate(&stack_running)?;
    assert_eq!(
        recovered,
        super::SpeculativeGateOutcome::Failed {
            gate_id: "interrupted across restart".to_owned(),
        }
    );
    let updated_receipt = port2
        .load_gate_receipt(&stack_running)?
        .ok_or_else(|| "expected updated receipt".to_owned())?;
    assert!(matches!(
        updated_receipt.state,
        super::StackGateState::Failed { ref reason, .. } if reason == "interrupted across restart"
    ));

    // Missing receipt also fails closed rather than returning Pending.
    let missing_id = content_id('e')?;
    assert_eq!(
        port2.poll_speculative_gate(&missing_id)?,
        super::SpeculativeGateOutcome::Failed {
            gate_id: "missing_gate_receipt".to_owned(),
        }
    );
    Ok(())
}

#[test]
fn subprocess_port_capacity_limit_refuses_eviction_of_running_workers() -> Result<(), String> {
    use super::SpeculativeTrainPort;

    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let (jj_bin, repo_dir, base_revision, _base_commit, c0_change, c1_change) =
        make_real_jj_stack_fixture(dir.path())?;
    let state_root = dir.path().join("state");
    let copy_branchfs = dir.path().join("copy-branchfs.nu");
    write_fake_branchfs_copy(&copy_branchfs, true)?;
    let lattice_log = dir.path().join("lattice.log");
    let lattice_bin = dir.path().join("slow-lattice.nu");
    write_fake_lattice(&lattice_bin, &lattice_log, Some("250ms"), "passed", 0, 0)?;

    let port = super::SubprocessSpeculativePort::new(jj_bin, copy_branchfs, repo_dir, state_root)
        .with_lattice_binary(lattice_bin)
        .with_lattice_workflow("ci-gate")
        .with_max_in_flight_gates(1);

    let stack_a = content_id('1')?;
    let stack_b = content_id('2')?;
    let c0_id = kiln_types::CandidateId::new("c0").map_err(|error| error.message)?;
    let c1_id = kiln_types::CandidateId::new("c1").map_err(|error| error.message)?;

    port.materialize_branchfs_stack(
        &stack_a,
        &base_revision,
        std::slice::from_ref(&c0_id),
        std::slice::from_ref(&c0_change),
        1,
    )?;
    port.materialize_branchfs_stack(
        &stack_b,
        &base_revision,
        std::slice::from_ref(&c1_id),
        std::slice::from_ref(&c1_change),
        1,
    )?;

    port.launch_speculative_gate(&stack_a, std::slice::from_ref(&c0_id), 1)?;
    assert_eq!(
        port.poll_speculative_gate(&stack_a)?,
        super::SpeculativeGateOutcome::Pending
    );

    // At capacity (1/1): launching stack_b must fail without evicting stack_a.
    let cap_err = port
        .launch_speculative_gate(&stack_b, &[c1_id], 1)
        .expect_err_or_msg("capacity exhaustion must reject new launch");
    assert!(
        cap_err.contains("speculative_gate_capacity_exhausted"),
        "expected speculative_gate_capacity_exhausted, got: {cap_err}"
    );
    assert_eq!(
        port.poll_speculative_gate(&stack_a)?,
        super::SpeculativeGateOutcome::Pending
    );
    assert_eq!(
        poll_until_done(&port, &stack_a)?,
        super::SpeculativeGateOutcome::Passed
    );
    Ok(())
}

#[test]
fn subprocess_port_lattice_json_failure_fails_closed() -> Result<(), String> {
    use super::SpeculativeTrainPort;

    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let (jj_bin, repo_dir, base_revision, _base_commit, c0_change, _c1_change) =
        make_real_jj_stack_fixture(dir.path())?;
    let state_root = dir.path().join("state");
    let copy_branchfs = dir.path().join("copy-branchfs.nu");
    write_fake_branchfs_copy(&copy_branchfs, true)?;
    let lattice_log = dir.path().join("lattice.log");
    let lattice_bin = dir.path().join("fail-lattice.nu");
    // Even with exit code 0, JSON status="failed" / failures=1 must fail closed.
    write_fake_lattice(&lattice_bin, &lattice_log, None, "failed", 1, 0)?;

    let port = super::SubprocessSpeculativePort::new(jj_bin, copy_branchfs, repo_dir, state_root)
        .with_lattice_binary(lattice_bin)
        .with_lattice_workflow("ci-gate");

    let stack_id = content_id('7')?;
    let c0_id = kiln_types::CandidateId::new("c0").map_err(|error| error.message)?;
    let candidates = vec![c0_id];
    let jj_changes = vec![c0_change];

    port.materialize_branchfs_stack(&stack_id, &base_revision, &candidates, &jj_changes, 1)?;
    port.launch_speculative_gate(&stack_id, &candidates, 1)?;
    let outcome = poll_until_done(&port, &stack_id)?;
    assert!(
        matches!(outcome, super::SpeculativeGateOutcome::Failed { ref gate_id } if gate_id.contains("lattice:ci-gate")),
        "expected Failed for lattice:ci-gate, got {outcome:?}"
    );
    let land_err = port
        .land_jj_prefix(&stack_id, &base_revision, &candidates, &jj_changes)
        .expect_err_or_msg("failed lattice gate must not land");
    assert!(
        land_err.contains("speculative_land_gate_not_passed"),
        "expected speculative_land_gate_not_passed, got: {land_err}"
    );
    Ok(())
}

#[test]
fn driver_step_fast_flushes_small_green_conflict_aware_batch_without_30m_wait() -> Result<(), String>
{
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let fleet_db = dir.path().join("fleet.sqlite");
    let store = std::sync::Arc::new(super::MergeTrainStore::open(&fleet_db)?);

    // Set base SHA and enqueue two PRs where PR 201 and PR 202 conflict on the same file,
    // while PR 203 is disjoint — verifying ConflictAware grouping + idle fast-flush.
    store
        .apply_sequence(
            vec![
                kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                    target_branch: "dev".to_owned(),
                    new_base_sha: "1111111111111111111111111111111111111111".to_owned(),
                    observed_at_ms: 9_000,
                },
                kiln_review_core::merge_train::MergeTrainCommand::Enqueue {
                    pr_number: 201,
                    repository: "OnixResearch/kiln".to_owned(),
                    target_branch: "dev".to_owned(),
                    head_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                    change_id: Some("kzvqplm1".to_owned()),
                    author: "alice".to_owned(),
                    reviewed: true,
                    last_green_ms: Some(9_500),
                    enqueued_at_ms: 10_000,
                },
                kiln_review_core::merge_train::MergeTrainCommand::SetTouchedPaths {
                    pr_number: 201,
                    touched_paths: vec!["crates/a/src/lib.rs".to_owned()],
                },
                kiln_review_core::merge_train::MergeTrainCommand::Enqueue {
                    pr_number: 202,
                    repository: "OnixResearch/kiln".to_owned(),
                    target_branch: "dev".to_owned(),
                    head_sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
                    change_id: Some("kzvqplm2".to_owned()),
                    author: "bob".to_owned(),
                    reviewed: true,
                    last_green_ms: Some(9_600),
                    enqueued_at_ms: 10_100,
                },
                kiln_review_core::merge_train::MergeTrainCommand::SetTouchedPaths {
                    pr_number: 202,
                    touched_paths: vec!["crates/a/src/lib.rs".to_owned()],
                },
                kiln_review_core::merge_train::MergeTrainCommand::Enqueue {
                    pr_number: 203,
                    repository: "OnixResearch/kiln".to_owned(),
                    target_branch: "dev".to_owned(),
                    head_sha: "cccccccccccccccccccccccccccccccccccccccc".to_owned(),
                    change_id: Some("kzvqplm3".to_owned()),
                    author: "carol".to_owned(),
                    reviewed: true,
                    last_green_ms: Some(9_700),
                    enqueued_at_ms: 10_200,
                },
                kiln_review_core::merge_train::MergeTrainCommand::SetTouchedPaths {
                    pr_number: 203,
                    touched_paths: vec!["crates/b/src/lib.rs".to_owned()],
                },
            ],
            10_200,
        )
        .map_err(|error| error.to_string())?;

    let port = std::sync::Arc::new(ScriptedTrainPort::new(&[]));
    let mut driver = super::MergeTrainDriver::new(
        std::sync::Arc::clone(&store),
        std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
        Vec::new(),
    );

    // At t = 10_000 + DEFAULT_IDLE_FAST_FLUSH_MS (only 15s, well below 30m DEFAULT_BATCH_WAIT_MS):
    // driver plans the non-overlapping batch [201, 203], leaving conflicting PR 202 queued cleanly.
    let report = driver.step(10_000 + kiln_review_core::merge_train::DEFAULT_IDLE_FAST_FLUSH_MS)?;
    assert_eq!(report.merge_train_batches_planned, 1);
    let status = store.status()?;
    let active = status
        .active_batch
        .as_ref()
        .ok_or_else(|| "expected active batch planned via idle fast-flush".to_owned())?;
    assert_eq!(active.pr_numbers(), vec![201, 203]);
    Ok(())
}

#[test]
fn failure_trace_sanitizes_host_whitespace_and_control_wrapped_blanks_for_kiln_sim() {
    let record = super::failure_trace::build_claim_conflict_failure_trace(
        &super::failure_trace::ClaimConflictTraceInput {
            repository: "onixresearch/kiln",
            host: "  aspen 3\t\n ",
            scope: "\x00   \x00",
            holder: "\x00\t  \x07",
            competing_holder: "peer-1",
            fence: 0,
            orphaned: true,
            at_ms: 42_000,
        },
    );
    let host = record
        .pointer("/hosts/0")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert_eq!(host, "aspen3");
    assert!(!host.chars().any(char::is_whitespace));
    assert_eq!(
        record
            .pointer("/events/0/kind/scope")
            .and_then(serde_json::Value::as_str),
        Some("unknown-scope")
    );
    assert_eq!(
        record
            .pointer("/events/0/kind/holder")
            .and_then(serde_json::Value::as_str),
        Some("unknown-holder")
    );
}

fn blake3_digest(ch: char) -> String {
    format!("blake3:{}", ch.to_string().repeat(64))
}

fn make_derivation(
    drv_char: char,
    parent_char: char,
    out_char: char,
    early_cutoff_hit: bool,
) -> kiln_review_core::merge_train::TransformDerivationRef {
    kiln_review_core::merge_train::TransformDerivationRef {
        derivation_blake3: blake3_digest(drv_char),
        parent_tree_blake3: blake3_digest(parent_char),
        output_tree_blake3: blake3_digest(out_char),
        op_kind: "ast_refactor".to_owned(),
        early_cutoff_hit,
    }
}

fn configure_commutative_parallel_policy(
    store: &super::MergeTrainStore,
    now_ms: u64,
) -> Result<(), String> {
    let mut policy = kiln_review_core::merge_train::MergeTrainPolicy::autonomous_fast_flush();
    policy.grouping_mode = kiln_review_core::merge_train::BatchGroupingMode::CommutativeParallel;
    store
        .update_policy(policy, now_ms)
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn enqueue_pr_with_derivation(
    store: &super::MergeTrainStore,
    pr_number: u64,
    sha_char: char,
    enqueued_at_ms: u64,
    touched_paths: Vec<String>,
    derivation: Option<kiln_review_core::merge_train::TransformDerivationRef>,
) -> Result<(), String> {
    let mut commands = vec![
        kiln_review_core::merge_train::MergeTrainCommand::Enqueue {
            pr_number,
            repository: "OnixResearch/kiln".to_owned(),
            target_branch: "dev".to_owned(),
            head_sha: sha_char.to_string().repeat(40),
            change_id: Some(format!("kzvqpl{pr_number}")),
            author: format!("author-{pr_number}"),
            reviewed: true,
            last_green_ms: Some(enqueued_at_ms.saturating_sub(100)),
            enqueued_at_ms,
        },
        kiln_review_core::merge_train::MergeTrainCommand::SetTouchedPaths {
            pr_number,
            touched_paths,
        },
    ];
    if let Some(derivation) = derivation {
        commands.push(
            kiln_review_core::merge_train::MergeTrainCommand::AttachDerivationRef {
                pr_number,
                derivation,
            },
        );
    }
    store
        .apply_sequence(commands, enqueued_at_ms)
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[test]
fn driver_autonomously_proves_and_batches_overlapping_commuting_prs_in_parallel()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let store = std::sync::Arc::new(super::MergeTrainStore::open(
        &dir.path().join("fleet.sqlite"),
    )?);
    configure_commutative_parallel_policy(&store, 9_000)?;
    let base_sha = "1111111111111111111111111111111111111111";
    store
        .apply(
            kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                target_branch: "dev".to_owned(),
                new_base_sha: base_sha.to_owned(),
                observed_at_ms: 9_000,
            },
            9_000,
        )
        .map_err(|error| error.to_string())?;

    // Both PR 301 and PR 302 touch the exact same non-mechanical file, so without
    // an autonomous commutativity proof they would be serialized.
    enqueue_pr_with_derivation(
        &store,
        301,
        'a',
        10_000,
        vec!["crates/shared/src/lib.rs".to_owned()],
        Some(make_derivation('a', '0', '1', false)),
    )?;
    enqueue_pr_with_derivation(
        &store,
        302,
        'b',
        10_100,
        vec!["crates/shared/src/lib.rs".to_owned()],
        Some(make_derivation('b', '0', '2', true)),
    )?;

    let base_tree = blake3_digest('0');
    let prover = std::sync::Arc::new(
        super::FakeCommutativityProver::inconclusive_by_default()
            .with_commuting_pair(301, 302, base_sha, &base_tree, false),
    );
    let port = std::sync::Arc::new(ScriptedTrainPort::new(&[]));
    let mut driver = super::MergeTrainDriver::new(
        std::sync::Arc::clone(&store),
        std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
        Vec::new(),
    )
    .with_commutativity_prover(
        std::sync::Arc::clone(&prover) as std::sync::Arc<dyn super::CommutativityProverPort>
    );

    let step_at = 10_000 + kiln_review_core::merge_train::DEFAULT_IDLE_FAST_FLUSH_MS;
    let report = driver.step(step_at)?;
    assert_eq!(report.commutativity_probes_attempted, 1);
    assert_eq!(report.commutativity_proofs_recorded, 1);
    assert_eq!(report.commutativity_probes_failed_closed, 0);
    assert_eq!(report.merge_train_batches_planned, 1);
    assert_eq!(prover.call_count(), 1);

    let state = store.load_state()?;
    assert_eq!(state.commutativity_proofs.len(), 1);
    let active = state
        .active_batch
        .as_ref()
        .ok_or_else(|| "expected parallel commutative batch to be planned".to_owned())?;
    assert_eq!(active.pr_numbers(), vec![301, 302]);
    assert!(
        active.commutative_batch_verified,
        "overlapping PRs proved by prover must be verified as a commutative parallel batch"
    );
    assert_eq!(state.metrics.commutative_batches_planned_total, 1);
    assert_eq!(state.metrics.early_cutoff_reuses_total, 1);
    Ok(())
}

#[test]
fn driver_keeps_non_commuting_pair_serialized_while_admitting_unrelated_disjoint_pr()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let store = std::sync::Arc::new(super::MergeTrainStore::open(
        &dir.path().join("fleet.sqlite"),
    )?);
    configure_commutative_parallel_policy(&store, 9_000)?;
    let base_sha = "2222222222222222222222222222222222222222";
    store
        .apply(
            kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                target_branch: "dev".to_owned(),
                new_base_sha: base_sha.to_owned(),
                observed_at_ms: 9_000,
            },
            9_000,
        )
        .map_err(|error| error.to_string())?;

    // PR 401 and PR 402 overlap and do NOT commute; PR 403 is path-disjoint.
    enqueue_pr_with_derivation(
        &store,
        401,
        'a',
        10_000,
        vec!["crates/shared/src/lib.rs".to_owned()],
        Some(make_derivation('a', '0', '1', false)),
    )?;
    enqueue_pr_with_derivation(
        &store,
        402,
        'b',
        10_100,
        vec!["crates/shared/src/lib.rs".to_owned()],
        Some(make_derivation('b', '0', '2', false)),
    )?;
    enqueue_pr_with_derivation(
        &store,
        403,
        'c',
        10_200,
        vec!["crates/other/src/lib.rs".to_owned()],
        Some(make_derivation('c', '0', '3', false)),
    )?;

    let prover = std::sync::Arc::new(
        super::FakeCommutativityProver::inconclusive_by_default().with_pair_result(
            401,
            402,
            Ok(super::CommutativityProbeOutcome::NonCommuting {
                reason: "diverging edits on crates/shared/src/lib.rs".to_owned(),
            }),
        ),
    );
    let port = std::sync::Arc::new(ScriptedTrainPort::new(&[]));
    let mut driver = super::MergeTrainDriver::new(
        std::sync::Arc::clone(&store),
        std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
        Vec::new(),
    )
    .with_commutativity_prover(
        std::sync::Arc::clone(&prover) as std::sync::Arc<dyn super::CommutativityProverPort>
    );

    let step_at = 10_000 + kiln_review_core::merge_train::DEFAULT_IDLE_FAST_FLUSH_MS;
    let report = driver.step(step_at)?;
    // Only (401, 402) overlaps; (401, 403) and (402, 403) are already path-disjoint so skipped!
    assert_eq!(report.commutativity_probes_attempted, 1);
    assert_eq!(report.commutativity_proofs_recorded, 0);
    assert_eq!(report.commutativity_probes_failed_closed, 1);
    assert_eq!(report.merge_train_batches_planned, 1);

    let state = store.load_state()?;
    assert!(state.commutativity_proofs.is_empty());
    let active = state
        .active_batch
        .as_ref()
        .ok_or_else(|| "expected active batch with PR 401 and disjoint PR 403".to_owned())?;
    assert_eq!(active.pr_numbers(), vec![401, 403]);
    Ok(())
}

#[test]
fn driver_fails_closed_on_prover_timeout_and_malformed_json_without_stalling_tick()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let base_sha = "3333333333333333333333333333333333333333";

    // Case 1: Prover returns TimedOut error -> fails closed to serial ordering, tick succeeds.
    {
        let store = std::sync::Arc::new(super::MergeTrainStore::open(
            &dir.path().join("timeout.sqlite"),
        )?);
        configure_commutative_parallel_policy(&store, 9_000)?;
        store
            .apply(
                kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                    target_branch: "dev".to_owned(),
                    new_base_sha: base_sha.to_owned(),
                    observed_at_ms: 9_000,
                },
                9_000,
            )
            .map_err(|error| error.to_string())?;
        enqueue_pr_with_derivation(
            &store,
            501,
            'a',
            10_000,
            vec!["crates/shared/src/lib.rs".to_owned()],
            Some(make_derivation('a', '0', '1', false)),
        )?;
        enqueue_pr_with_derivation(
            &store,
            502,
            'b',
            10_100,
            vec!["crates/shared/src/lib.rs".to_owned()],
            Some(make_derivation('b', '0', '2', false)),
        )?;

        let prover = std::sync::Arc::new(super::FakeCommutativityProver::new(Err(
            super::CommutativityProverError::TimedOut { timeout_ms: 10_000 },
        )));
        let port = std::sync::Arc::new(ScriptedTrainPort::new(&[]));
        let mut driver = super::MergeTrainDriver::new(
            std::sync::Arc::clone(&store),
            std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
            Vec::new(),
        )
        .with_commutativity_prover(
            std::sync::Arc::clone(&prover) as std::sync::Arc<dyn super::CommutativityProverPort>
        );

        let report =
            driver.step(10_000 + kiln_review_core::merge_train::DEFAULT_IDLE_FAST_FLUSH_MS)?;
        assert_eq!(report.commutativity_probes_attempted, 1);
        assert_eq!(report.commutativity_proofs_recorded, 0);
        assert_eq!(report.commutativity_probes_failed_closed, 1);
        assert_eq!(report.merge_train_batches_planned, 1);
        let active = store
            .status()?
            .active_batch
            .ok_or_else(|| "expected serial head PR 501 batch".to_owned())?;
        assert_eq!(active.pr_numbers(), vec![501]);
    }

    // Case 2: SubprocessDrvcsProverPort returning malformed JSON -> fails closed cleanly.
    {
        let store = std::sync::Arc::new(super::MergeTrainStore::open(
            &dir.path().join("malformed.sqlite"),
        )?);
        configure_commutative_parallel_policy(&store, 9_000)?;
        store
            .apply(
                kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                    target_branch: "dev".to_owned(),
                    new_base_sha: base_sha.to_owned(),
                    observed_at_ms: 9_000,
                },
                9_000,
            )
            .map_err(|error| error.to_string())?;
        enqueue_pr_with_derivation(
            &store,
            511,
            'a',
            10_000,
            vec!["crates/shared/src/lib.rs".to_owned()],
            Some(make_derivation('a', '0', '1', false)),
        )?;
        enqueue_pr_with_derivation(
            &store,
            512,
            'b',
            10_100,
            vec!["crates/shared/src/lib.rs".to_owned()],
            Some(make_derivation('b', '0', '2', false)),
        )?;

        let repo_root = dir.path().join("malformed-repo");
        std::fs::create_dir_all(&repo_root).map_err(|error| error.to_string())?;
        let drvs_dir = dir.path().join("malformed-drvs");
        std::fs::create_dir_all(&drvs_dir).map_err(|error| error.to_string())?;
        std::fs::write(drvs_dir.join(format!("{}.json", "a".repeat(64))), "{}\n")
            .map_err(|error| error.to_string())?;
        std::fs::write(drvs_dir.join(format!("{}.json", "b".repeat(64))), "{}\n")
            .map_err(|error| error.to_string())?;

        let nu_bin = find_program_in_path("nu")?;
        let bad_prover_script = dir.path().join("malformed-drvcs.nu");
        std::fs::write(
            &bad_prover_script,
            "def --wrapped main [...args] { print \"{broken json\" }\n",
        )
        .map_err(|error| error.to_string())?;
        let prover = std::sync::Arc::new(
            super::SubprocessDrvcsProverPort::new(nu_bin)
                .with_repo_root(repo_root)
                .with_derivations_dir(drvs_dir)
                .with_test_prefix_args([bad_prover_script]),
        );
        let port = std::sync::Arc::new(ScriptedTrainPort::new(&[]));
        let mut driver = super::MergeTrainDriver::new(
            std::sync::Arc::clone(&store),
            std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
            Vec::new(),
        )
        .with_commutativity_prover(
            std::sync::Arc::clone(&prover) as std::sync::Arc<dyn super::CommutativityProverPort>
        );

        let report =
            driver.step(10_000 + kiln_review_core::merge_train::DEFAULT_IDLE_FAST_FLUSH_MS)?;
        assert_eq!(report.commutativity_probes_attempted, 1);
        assert_eq!(report.commutativity_proofs_recorded, 0);
        assert_eq!(report.commutativity_probes_failed_closed, 1);
        let active = store
            .status()?
            .active_batch
            .ok_or_else(|| "expected serial head PR 511 batch".to_owned())?;
        assert_eq!(active.pr_numbers(), vec![511]);
    }
    Ok(())
}

#[derive(Debug)]
struct PendingTrainPort;

impl super::SpeculativeTrainPort for PendingTrainPort {
    fn materialize_branchfs_stack(
        &self,
        _stack_identity: &kiln_types::ContentId,
        _base_revision: &kiln_types::ContentId,
        _candidates: &[kiln_types::CandidateId],
        _jj_changes: &[String],
        _generation: u64,
    ) -> Result<(), String> {
        Ok(())
    }

    fn launch_speculative_gate(
        &self,
        _stack_identity: &kiln_types::ContentId,
        _candidates: &[kiln_types::CandidateId],
        _generation: u64,
    ) -> Result<(), String> {
        Ok(())
    }

    fn poll_speculative_gate(
        &self,
        _stack_identity: &kiln_types::ContentId,
    ) -> Result<super::SpeculativeGateOutcome, String> {
        Ok(super::SpeculativeGateOutcome::Pending)
    }

    fn land_jj_prefix(
        &self,
        _stack_identity: &kiln_types::ContentId,
        base_revision: &kiln_types::ContentId,
        _candidates: &[kiln_types::CandidateId],
        _jj_changes: &[String],
    ) -> Result<kiln_types::ContentId, String> {
        Ok(base_revision.clone())
    }

    fn abort_branchfs_stack(
        &self,
        _stack_identity: &kiln_types::ContentId,
        _reason: kiln_ci_core::speculative_train::AbortReason,
    ) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn driver_respects_per_tick_commutativity_probe_cap() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let store = std::sync::Arc::new(super::MergeTrainStore::open(
        &dir.path().join("cap.sqlite"),
    )?);
    let mut policy = kiln_review_core::merge_train::MergeTrainPolicy::autonomous_fast_flush();
    policy.grouping_mode = kiln_review_core::merge_train::BatchGroupingMode::CommutativeParallel;
    // Keep batch_wait long and fast-flush disabled on these ticks so queue stays un-flushed
    // while we verify exact per-tick probe capping across multiple overlapping PRs.
    policy.idle_fast_flush_ms = None;
    policy.max_batch_size = 8;
    store
        .update_policy(policy, 9_000)
        .map_err(|error| error.to_string())?;

    let base_sha = "4444444444444444444444444444444444444444";
    store
        .apply(
            kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                target_branch: "dev".to_owned(),
                new_base_sha: base_sha.to_owned(),
                observed_at_ms: 9_000,
            },
            9_000,
        )
        .map_err(|error| error.to_string())?;

    // 4 overlapping PRs => 6 unordered overlapping pairs.
    for (idx, (pr, ch)) in [(601, 'a'), (602, 'b'), (603, 'c'), (604, 'd')]
        .into_iter()
        .enumerate()
    {
        enqueue_pr_with_derivation(
            &store,
            pr,
            ch,
            10_000 + idx as u64 * 10,
            vec!["crates/shared/src/lib.rs".to_owned()],
            Some(make_derivation(ch, '0', ch, false)),
        )?;
    }

    let base_tree = blake3_digest('0');
    let prover = std::sync::Arc::new(
        super::FakeCommutativityProver::inconclusive_by_default()
            .with_commuting_pair(601, 602, base_sha, &base_tree, false)
            .with_commuting_pair(601, 603, base_sha, &base_tree, false)
            .with_commuting_pair(602, 603, base_sha, &base_tree, false)
            .with_commuting_pair(601, 604, base_sha, &base_tree, false)
            .with_commuting_pair(602, 604, base_sha, &base_tree, false)
            .with_commuting_pair(603, 604, base_sha, &base_tree, false),
    );
    let port = std::sync::Arc::new(PendingTrainPort);
    let mut driver = super::MergeTrainDriver::new(
        std::sync::Arc::clone(&store),
        std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
        Vec::new(),
    )
    .with_commutativity_prover(
        std::sync::Arc::clone(&prover) as std::sync::Arc<dyn super::CommutativityProverPort>
    )
    .with_max_commutativity_probes_per_tick(2);

    // Tick 1: at most 2 probes executed even though 6 overlapping pairs exist.
    let report1 = driver.step(10_500)?;
    assert_eq!(report1.commutativity_probes_attempted, 2);
    assert_eq!(report1.commutativity_proofs_recorded, 2);
    assert_eq!(prover.call_count(), 2);
    assert_eq!(store.load_state()?.commutativity_proofs.len(), 2);

    // Tick 2: already-proved pairs are skipped and the next 2 pairs are proved.
    let report2 = driver.step(10_600)?;
    assert_eq!(report2.commutativity_probes_attempted, 2);
    assert_eq!(report2.commutativity_proofs_recorded, 2);
    assert_eq!(prover.call_count(), 4);
    assert_eq!(store.load_state()?.commutativity_proofs.len(), 4);

    // Verify prefix-growing order probed (601, 602), (601, 603), (602, 603), (601, 604).
    let pairs: Vec<(u64, u64)> = prover
        .recorded_requests()
        .iter()
        .map(super::CommutativityProbeRequest::canonical_pair)
        .collect();
    assert_eq!(pairs, vec![(601, 602), (601, 603), (602, 603), (601, 604)]);
    Ok(())
}

#[test]
fn driver_never_invokes_prover_outside_commutative_parallel_mode() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let base_sha = "5555555555555555555555555555555555555555";
    let base_tree = blake3_digest('0');

    for (label, mode) in [
        (
            "strict_fifo",
            kiln_review_core::merge_train::BatchGroupingMode::StrictFifo,
        ),
        (
            "conflict_aware",
            kiln_review_core::merge_train::BatchGroupingMode::ConflictAware,
        ),
    ] {
        let store = std::sync::Arc::new(super::MergeTrainStore::open(
            &dir.path().join(format!("{label}.sqlite")),
        )?);
        let mut policy = kiln_review_core::merge_train::MergeTrainPolicy::autonomous_fast_flush();
        policy.grouping_mode = mode;
        store
            .update_policy(policy, 9_000)
            .map_err(|error| error.to_string())?;
        store
            .apply(
                kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                    target_branch: "dev".to_owned(),
                    new_base_sha: base_sha.to_owned(),
                    observed_at_ms: 9_000,
                },
                9_000,
            )
            .map_err(|error| error.to_string())?;
        enqueue_pr_with_derivation(
            &store,
            701,
            'a',
            10_000,
            vec!["crates/shared/src/lib.rs".to_owned()],
            Some(make_derivation('a', '0', '1', false)),
        )?;
        enqueue_pr_with_derivation(
            &store,
            702,
            'b',
            10_100,
            vec!["crates/shared/src/lib.rs".to_owned()],
            Some(make_derivation('b', '0', '2', false)),
        )?;

        let prover = std::sync::Arc::new(
            super::FakeCommutativityProver::inconclusive_by_default()
                .with_commuting_pair(701, 702, base_sha, &base_tree, false),
        );
        let port = std::sync::Arc::new(PendingTrainPort);
        let mut driver = super::MergeTrainDriver::new(
            std::sync::Arc::clone(&store),
            std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
            Vec::new(),
        )
        .with_commutativity_prover(
            std::sync::Arc::clone(&prover) as std::sync::Arc<dyn super::CommutativityProverPort>
        );

        let report =
            driver.step(10_000 + kiln_review_core::merge_train::DEFAULT_IDLE_FAST_FLUSH_MS)?;
        assert_eq!(
            prover.call_count(),
            0,
            "mode {label} must never invoke commutativity prover"
        );
        assert_eq!(report.commutativity_probes_attempted, 0);
        assert_eq!(report.commutativity_proofs_recorded, 0);
        assert!(store.load_state()?.commutativity_proofs.is_empty());
    }
    Ok(())
}

#[test]
fn driver_negative_cache_prevents_inconclusive_or_errored_head_pair_from_starving_later_pairs()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let store = std::sync::Arc::new(super::MergeTrainStore::open(
        &dir.path().join("starvation.sqlite"),
    )?);
    let mut policy = kiln_review_core::merge_train::MergeTrainPolicy::autonomous_fast_flush();
    policy.grouping_mode = kiln_review_core::merge_train::BatchGroupingMode::CommutativeParallel;
    policy.idle_fast_flush_ms = None;
    policy.max_batch_size = 8;
    store
        .update_policy(policy, 9_000)
        .map_err(|error| error.to_string())?;

    let base_sha = "6666666666666666666666666666666666666666";
    let base_tree = blake3_digest('0');
    store
        .apply(
            kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                target_branch: "dev".to_owned(),
                new_base_sha: base_sha.to_owned(),
                observed_at_ms: 9_000,
            },
            9_000,
        )
        .map_err(|error| error.to_string())?;

    // 3 overlapping PRs: (801, 802) returns Inconclusive; (801, 803) commutes.
    for (idx, (pr, ch)) in [(801, 'a'), (802, 'b'), (803, 'c')].into_iter().enumerate() {
        enqueue_pr_with_derivation(
            &store,
            pr,
            ch,
            10_000 + idx as u64 * 10,
            vec!["crates/shared/src/lib.rs".to_owned()],
            Some(make_derivation(ch, '0', ch, false)),
        )?;
    }

    let prover = std::sync::Arc::new(
        super::FakeCommutativityProver::inconclusive_by_default()
            .with_pair_result(
                801,
                802,
                Ok(super::CommutativityProbeOutcome::Inconclusive {
                    reason: "missing local derivation json".to_owned(),
                }),
            )
            .with_commuting_pair(801, 803, base_sha, &base_tree, false),
    );
    let port = std::sync::Arc::new(PendingTrainPort);
    let mut driver = super::MergeTrainDriver::new(
        std::sync::Arc::clone(&store),
        std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
        Vec::new(),
    )
    .with_commutativity_prover(
        std::sync::Arc::clone(&prover) as std::sync::Arc<dyn super::CommutativityProverPort>
    )
    .with_max_commutativity_probes_per_tick(1);

    // Tick 1 probes (801, 802) -> Inconclusive and caches it.
    let r1 = driver.step(10_500)?;
    assert_eq!(r1.commutativity_probes_attempted, 1);
    assert_eq!(r1.commutativity_probes_failed_closed, 1);
    assert_eq!(r1.commutativity_proofs_recorded, 0);

    // Tick 2 skips cached (801, 802) and proves (801, 803) instead of starving!
    let r2 = driver.step(10_600)?;
    assert_eq!(r2.commutativity_probes_attempted, 1);
    assert_eq!(r2.commutativity_proofs_recorded, 1);
    let pairs: Vec<(u64, u64)> = prover
        .recorded_requests()
        .iter()
        .map(super::CommutativityProbeRequest::canonical_pair)
        .collect();
    assert_eq!(pairs, vec![(801, 802), (801, 803)]);
    Ok(())
}

#[test]
fn driver_rejects_proof_with_mismatched_base_tree_blake3_at_driver_boundary() -> Result<(), String>
{
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let store = std::sync::Arc::new(super::MergeTrainStore::open(
        &dir.path().join("base-tree-mismatch.sqlite"),
    )?);
    configure_commutative_parallel_policy(&store, 9_000)?;
    let base_sha = "7777777777777777777777777777777777777777";
    store
        .apply(
            kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                target_branch: "dev".to_owned(),
                new_base_sha: base_sha.to_owned(),
                observed_at_ms: 9_000,
            },
            9_000,
        )
        .map_err(|error| error.to_string())?;

    // Both derivations have parent_tree_blake3 = digest('0').
    enqueue_pr_with_derivation(
        &store,
        901,
        'a',
        10_000,
        vec!["crates/shared/src/lib.rs".to_owned()],
        Some(make_derivation('a', '0', '1', false)),
    )?;
    enqueue_pr_with_derivation(
        &store,
        902,
        'b',
        10_100,
        vec!["crates/shared/src/lib.rs".to_owned()],
        Some(make_derivation('b', '0', '2', false)),
    )?;

    // Malicious/buggy prover returns a valid-looking proof bound to a DIFFERENT base_tree_blake3 ('9').
    let wrong_base_tree = blake3_digest('9');
    let prover = std::sync::Arc::new(
        super::FakeCommutativityProver::inconclusive_by_default().with_commuting_pair(
            901,
            902,
            base_sha,
            &wrong_base_tree,
            false,
        ),
    );
    let port = std::sync::Arc::new(PendingTrainPort);
    let mut driver = super::MergeTrainDriver::new(
        std::sync::Arc::clone(&store),
        std::sync::Arc::clone(&port) as std::sync::Arc<dyn super::SpeculativeTrainPort>,
        Vec::new(),
    )
    .with_commutativity_prover(
        std::sync::Arc::clone(&prover) as std::sync::Arc<dyn super::CommutativityProverPort>
    );

    let report = driver.step(10_000 + kiln_review_core::merge_train::DEFAULT_IDLE_FAST_FLUSH_MS)?;
    assert_eq!(report.commutativity_probes_attempted, 1);
    assert_eq!(report.commutativity_proofs_recorded, 0);
    assert_eq!(report.commutativity_probes_failed_closed, 1);

    let state = store.load_state()?;
    assert!(state.commutativity_proofs.is_empty());
    let active = state
        .active_batch
        .as_ref()
        .ok_or_else(|| "expected serial head PR 901 batch".to_owned())?;
    assert_eq!(active.pr_numbers(), vec![901]);
    Ok(())
}

#[test]
fn subprocess_port_unmounts_branchfs_on_materialize_conflict_or_error() -> Result<(), String> {
    use super::SpeculativeTrainPort;

    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let (jj_bin, repo_dir, base_revision, base_commit, _c0_change, _c1_change) =
        make_real_jj_stack_fixture(dir.path())?;

    // Create two conflicting edits to `base.txt` off `base_commit`.
    let run_jj = |args: &[&str]| -> Result<String, String> {
        let mut child = crate::exec::Child::new(&jj_bin, &repo_dir, 30_000, 65_536_u64).args(args);
        if let Some(path_env) = crate::runtime::env_var_os("PATH") {
            child = child.env("PATH", path_env);
        }
        child.run()?.require_success()?.stdout_text()
    };
    let _ = run_jj(&["new", &base_commit, "-m", "conflict-a"])?;
    std::fs::write(repo_dir.join("base.txt"), "conflict-a\n").map_err(|e| e.to_string())?;
    let conflict_a = run_jj(&["log", "-r", "@", "--no-graph", "-T", "change_id"])?;
    let _ = run_jj(&["new", &base_commit, "-m", "conflict-b"])?;
    std::fs::write(repo_dir.join("base.txt"), "conflict-b\n").map_err(|e| e.to_string())?;
    let conflict_b = run_jj(&["log", "-r", "@", "--no-graph", "-T", "change_id"])?;
    let _ = run_jj(&["new", &base_commit])?;

    let state_root = dir.path().join("state");
    let branchfs_bin = dir.path().join("branchfs.nu");
    write_fake_branchfs_copy(&branchfs_bin, true)?;
    let port =
        super::SubprocessSpeculativePort::new(jj_bin, branchfs_bin, repo_dir, state_root.clone());

    let stack_id =
        kiln_types::ContentId::from_blake3_hex("c".repeat(64)).map_err(|err| err.message)?;
    let c0 = kiln_types::CandidateId::new("pr-10").map_err(|err| err.message)?;
    let c1 = kiln_types::CandidateId::new("pr-11").map_err(|err| err.message)?;
    let err = port
        .materialize_branchfs_stack(
            &stack_id,
            &base_revision,
            &[c0, c1],
            &[conflict_a, conflict_b],
            1,
        )
        .err()
        .ok_or("conflicting stack must fail materialization")?;
    assert!(
        err.contains("speculative_stack_conflict"),
        "expected speculative_stack_conflict, got: {err}"
    );
    let short: String = stack_id.as_str().chars().take(12).collect();
    let socket = state_root.join("sockets").join(format!("mt-{short}.sock"));
    assert!(
        !socket.exists(),
        "RAII BranchFsMountGuard MUST unmount FUSE socket {} on conflict error",
        socket.display()
    );
    Ok(())
}

#[test]
fn subprocess_port_abort_cancels_running_gate_promptly() -> Result<(), String> {
    use super::SpeculativeTrainPort;

    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let (jj_bin, repo_dir, base_revision, _base_commit, c0_change, _c1_change) =
        make_real_jj_stack_fixture(dir.path())?;
    let state_root = dir.path().join("state");
    let branchfs_bin = dir.path().join("branchfs.nu");
    write_fake_branchfs_copy(&branchfs_bin, true)?;
    let lattice_log = dir.path().join("slow-abort-lattice.log");
    let lattice_bin = dir.path().join("slow-abort-lattice.nu");
    write_fake_lattice(&lattice_bin, &lattice_log, Some("20sec"), "passed", 0, 0)?;

    let port =
        super::SubprocessSpeculativePort::new(jj_bin, branchfs_bin, repo_dir, state_root.clone())
            .with_lattice_binary(lattice_bin)
            .with_lattice_workflow("ci-gate");

    let stack_id =
        kiln_types::ContentId::from_blake3_hex("d".repeat(64)).map_err(|err| err.message)?;
    let c0 = kiln_types::CandidateId::new("pr-20").map_err(|err| err.message)?;
    port.materialize_branchfs_stack(
        &stack_id,
        &base_revision,
        std::slice::from_ref(&c0),
        std::slice::from_ref(&c0_change),
        1,
    )?;
    port.launch_speculative_gate(&stack_id, std::slice::from_ref(&c0), 1)?;
    assert_eq!(
        port.poll_speculative_gate(&stack_id)?,
        super::SpeculativeGateOutcome::Pending
    );

    let start = std::time::Instant::now();
    port.abort_branchfs_stack(
        &stack_id,
        kiln_ci_core::speculative_train::AbortReason::BaseMoved,
    )?;
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "abort_branchfs_stack must cancel slow gate promptly (took {elapsed:?})"
    );
    assert!(
        !lattice_log.exists(),
        "cancelled gate must be killed before completing its 20s sleep"
    );
    let short: String = stack_id.as_str().chars().take(12).collect();
    let socket = state_root.join("sockets").join(format!("mt-{short}.sock"));
    assert!(!socket.exists(), "abort must unmount FUSE socket");
    assert!(matches!(
        port.poll_speculative_gate(&stack_id)?,
        super::SpeculativeGateOutcome::Failed { .. }
    ));
    Ok(())
}
