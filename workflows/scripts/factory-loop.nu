# Thin atomic node handlers for workflows/kiln-factory-loop.ncl (zero Python, zero POSIX).
# Each invocation binds every stage receipt to a unique run_id and candidate commit.

def init_env [] {
    let kiln_dir = ($env.KILN_REPO_ROOT? | default (pwd) | str trim)
    cd $kiln_dir
    $env.CARGO_TARGET_DIR = ($kiln_dir | path join "target")
    $env.CARGO_INCREMENTAL = "0"
    $env.PATH = (
        $env.PATH
        | prepend ($env.HOME | path join ".cargo" "bin")
        | prepend ($env.HOME | path join ".local" "bin")
        | prepend ($env.HOME | path join ".nix-profile" "bin")
    )
    $kiln_dir
}

def count_passed_tests [stdout: string] {
    let counts = (
        $stdout
        | lines
        | where {|l| ($l | str starts-with "test result: ok.") }
        | each {|l|
            let parts = ($l | parse -r 'test result: ok\. (?P<n>\d+) passed')
            if ($parts | is-empty) { 0 } else { ($parts | first | get n | into int) }
        }
    )
    if ($counts | is-empty) { 0 } else { $counts | math sum }
}

def assert_candidate_matches [expected_commit: string] {
    let cur = (^jj log -r "@" -n 1 --no-graph -T "commit_id" | complete)
    let live_commit = ($cur.stdout | str trim)
    if ($cur.exit_code != 0) or ($live_commit != $expected_commit) {
        error make { msg: $"fail-closed: live checkout commit ($live_commit) does not match bound candidate ($expected_commit)" }
    }
}

def resolve_run_ctx [stdin_text: string] {
    # Extract every FACTORY_RUN_DIR=<path> token delivered over Lattice stdin (raw lines or merged JSON payloads).
    # No ambient FACTORY_RUN_DIR env fallback: every downstream stage must receive its bound run_dir through the DAG.
    let matches = (
        $stdin_text
        | parse -r 'FACTORY_RUN_DIR=(?P<dir>[^\s"\\]+)'
        | get dir
        | uniq
    )
    if ($matches | length) != 1 {
        error make { msg: $"fail-closed: expected exactly 1 unique FACTORY_RUN_DIR on stdin pipe, got ($matches | to json -r)" }
    }
    let run_dir = ($matches | first)
    let meta_path = ($run_dir | path join "run-meta.json")
    if not ($meta_path | path exists) {
        error make { msg: $"fail-closed: missing run-meta.json in ($run_dir)" }
    }
    let meta = (open $meta_path)
    assert_candidate_matches $meta.candidate_commit
    { run_dir: $run_dir, meta: $meta }
}

def main [stage: string] {
    let stdin_text = ($in | default "")
    let kiln_dir = (init_env)

    match $stage {
        "preflight" => {
            let run_id = $"factory-(date now | format date '%Y%m%dT%H%M%S%f')-($nu.pid)"
            let base_dir = ($env.FACTORY_RUN_BASE? | default ($kiln_dir | path join "target" "factory-loop") | str trim)
            let run_dir = ($base_dir | path join $run_id)
            mkdir $run_dir
            let rev_res = (^jj log -r "@" -n 1 --no-graph -T "commit_id" | complete)
            let jj_st = (^jj status | complete)
            let commit = ($rev_res.stdout | str trim)
            if ($rev_res.exit_code != 0) or ($jj_st.exit_code != 0) or ($commit | is-empty) {
                error make { msg: "fail-closed: jj preflight failed" }
            }
            let started_ms = ((date now | into int) // 1000000)
            { run_id: $run_id, candidate_commit: $commit, run_dir: $run_dir, started_epoch_ms: $started_ms } | to json | save -f ($run_dir | path join "run-meta.json")
            print $"FACTORY_RUN_DIR=($run_dir)"
            print $"FACTORY_RUN_ID=($run_id)"
            print "FACTORY_PREFLIGHT=PASS"
        }
        "build-graph" => {
            let ctx = (resolve_run_ctx $stdin_text)
            let names = (^jj diff --name-only | complete)
            let bg = (^cargo test --locked -p kiln-build-graph | complete)
            let tail = ($"($bg.stdout)($bg.stderr)" | lines | last 40 | str join "\n")
            { run_id: $ctx.meta.run_id, candidate_commit: $ctx.meta.candidate_commit, scope: "build_graph_tests", exit_code: $bg.exit_code, changed_count: ($names.stdout | lines | length), tail: $tail } | to json | save -f ($ctx.run_dir | path join "build-graph.json")
            print $"FACTORY_RUN_DIR=($ctx.run_dir)"
            print $tail
            if ($names.exit_code != 0) or ($bg.exit_code != 0) { exit 1 }
            print "BUILD_GRAPH_TESTS=PASS"
        }
        "cairn" => {
            let ctx = (resolve_run_ctx $stdin_text)
            let st = (^cairn status --root . | complete)
            let gr = (^cairn change graph --root . --format json | complete)
            let chg = ($env.FACTORY_CAIRN_CHANGE? | default "" | str trim)
            let rd_req = not ($chg | is-empty)
            let rd = if $rd_req { (^cairn readiness $chg --root . --format json | complete) } else { { exit_code: 0, stdout: "{}", stderr: "" } }
            let rd_ok = (not $rd_req) or ($rd.exit_code == 0)
            let ct = (^cargo test --locked -p kiln-adapter-cairn | complete)
            { run_id: $ctx.meta.run_id, candidate_commit: $ctx.meta.candidate_commit, scope: "cairn_status_and_adapter", cairn_status_rc: $st.exit_code, change_graph_rc: $gr.exit_code, readiness_status: (if $rd_req { "checked" } else { "not_requested" }), readiness_rc: $rd.exit_code, adapter_cairn_test_rc: $ct.exit_code } | to json | save -f ($ctx.run_dir | path join "cairn-readiness.json")
            print $"FACTORY_RUN_DIR=($ctx.run_dir)"
            if ($st.exit_code != 0) or ($gr.exit_code != 0) or (not $rd_ok) or ($ct.exit_code != 0) { exit 1 }
            print "CAIRN_ADAPTER_CHECK=PASS"
        }
        "ci-core" => {
            let ctx = (resolve_run_ctx $stdin_text)
            let r = (^cargo test --locked -p kiln-ci-core | complete)
            let tail = ($"($r.stdout)($r.stderr)" | lines | last 60 | str join "\n")
            { run_id: $ctx.meta.run_id, candidate_commit: $ctx.meta.candidate_commit, arm: "ci_core", exit_code: $r.exit_code, tail: $tail } | to json | save -f ($ctx.run_dir | path join "ci-arm-core.json")
            print $"FACTORY_RUN_DIR=($ctx.run_dir)"
            print $"CI_ARM_CORE_RC=($r.exit_code)"
        }
        "ci-fleet" => {
            let ctx = (resolve_run_ctx $stdin_text)
            let r1 = (^cargo test --locked -p kiln-fleet-core -p kiln-impl-core | complete)
            let r2 = (^cargo test --locked -p kiln-fleet --lib | complete)
            let rc = if $r1.exit_code != 0 { $r1.exit_code } else { $r2.exit_code }
            let tail = ($"($r1.stdout)($r1.stderr)\n($r2.stdout)($r2.stderr)" | lines | last 60 | str join "\n")
            { run_id: $ctx.meta.run_id, candidate_commit: $ctx.meta.candidate_commit, arm: "fleet_control", exit_code: $rc, tail: $tail } | to json | save -f ($ctx.run_dir | path join "ci-arm-fleet.json")
            print $"FACTORY_RUN_DIR=($ctx.run_dir)"
            print $"CI_ARM_FLEET_RC=($rc)"
        }
        "ci-conf" => {
            let ctx = (resolve_run_ctx $stdin_text)
            let r1 = (^cargo test --locked -p kiln-adapter-lattice | complete)
            let r2 = (^cargo test --locked -p kiln-conformance --test repo_invariants | complete)
            let rc = if $r1.exit_code != 0 { $r1.exit_code } else { $r2.exit_code }
            let tail = ($"($r1.stdout)($r1.stderr)\n($r2.stdout)($r2.stderr)" | lines | last 60 | str join "\n")
            { run_id: $ctx.meta.run_id, candidate_commit: $ctx.meta.candidate_commit, arm: "conformance_lattice", exit_code: $rc, tail: $tail } | to json | save -f ($ctx.run_dir | path join "ci-arm-conformance.json")
            print $"FACTORY_RUN_DIR=($ctx.run_dir)"
            print $"CI_ARM_CONFORMANCE_RC=($rc)"
        }
        "ci-eval" => {
            let ctx = (resolve_run_ctx $stdin_text)
            let paths = [($ctx.run_dir | path join "ci-arm-core.json") ($ctx.run_dir | path join "ci-arm-fleet.json") ($ctx.run_dir | path join "ci-arm-conformance.json")]
            let arms = ($paths | each {|p|
                if ($p | path exists) {
                    let rec = (open $p)
                    if ($rec.run_id != $ctx.meta.run_id) or ($rec.candidate_commit != $ctx.meta.candidate_commit) {
                        { arm: $p, exit_code: 1, tail: "fail-closed: arm receipt run_id/commit mismatch" }
                    } else { $rec }
                } else {
                    { arm: $p, exit_code: 1, tail: "missing arm output" }
                }
            })
            let failed = ($arms | where {|a| $a.exit_code != 0 })
            let verdict = if ($failed | is-empty) { "PASS" } else { "FAIL" }
            { run_id: $ctx.meta.run_id, candidate_commit: $ctx.meta.candidate_commit, verdict: $verdict, arms: $arms } | to json | save -f ($ctx.run_dir | path join "ci-steps.json")
            print $"FACTORY_RUN_DIR=($ctx.run_dir)"
            print $"CI_REALIZATION=($verdict)"
        }
        "triage" => {
            let ctx = (resolve_run_ctx $stdin_text)
            let r1 = (^cargo test --locked -p kiln-ci-core failure_triage | complete)
            let r2 = (^cargo test --locked -p kiln-ci-core mneme_recall | complete)
            let p1 = (count_passed_tests $r1.stdout)
            let p2 = (count_passed_tests $r2.stdout)
            assert_candidate_matches $ctx.meta.candidate_commit
            let triage_ok = ($r1.exit_code == 0) and ($r2.exit_code == 0) and ($p1 > 0) and ($p2 > 0)
            let status = if $triage_ok { "triaged" } else { "triage_check_failed" }
            { run_id: $ctx.meta.run_id, candidate_commit: $ctx.meta.candidate_commit, status: $status, triage_contracts_ok: $triage_ok, failure_triage_check_rc: $r1.exit_code, failure_triage_passed: $p1, mneme_recall_check_rc: $r2.exit_code, mneme_recall_passed: $p2 } | to json | save -f ($ctx.run_dir | path join "failure-triage.json")
            $"FACTORY_VERDICT=FAIL\nscope=contract_gate\ntriage_status=($status)\n" | save -f ($ctx.run_dir | path join "FACTORY_VERDICT.txt")
            print $"FACTORY_RUN_DIR=($ctx.run_dir)"
            print $"TRIAGE_STATUS=($status)"
            print "FACTORY_VERDICT=FAIL"
            exit 1
        }
        "merge-train" => {
            let ctx = (resolve_run_ctx $stdin_text)
            let r1 = (^cargo test --locked -p kiln-ci-core speculative_train | complete)
            let r2 = (^cargo test --locked -p kiln-fleet delivery | complete)
            let p1 = (count_passed_tests $r1.stdout)
            let p2 = (count_passed_tests $r2.stdout)
            assert_candidate_matches $ctx.meta.candidate_commit
            let ok = ($r1.exit_code == 0) and ($r2.exit_code == 0) and ($p1 > 0) and ($p2 > 0)
            { run_id: $ctx.meta.run_id, candidate_commit: $ctx.meta.candidate_commit, speculative_train_rc: $r1.exit_code, speculative_train_passed: $p1, fleet_delivery_rc: $r2.exit_code, fleet_delivery_passed: $p2, passed_nonzero_ok: $ok } | to json | save -f ($ctx.run_dir | path join "merge-train.json")
            print $"FACTORY_RUN_DIR=($ctx.run_dir)"
            if not $ok {
                print "FACTORY_VERDICT=FAIL"
                print --stderr $"fail-closed: merge-train gate requires exit 0 and >0 passed tests [speculative_train rc=($r1.exit_code) passed=($p1), delivery rc=($r2.exit_code) passed=($p2)]"
                exit 1
            }
            print "MERGE_TRAIN_GATE=PASS"
        }
        "check-nonzero-tests" => {
            let passed = (count_passed_tests $stdin_text)
            if $passed <= 0 {
                print --stderr $"fail-closed: zero tests matched/passed [passed=($passed)]"
                exit 1
            }
            print $"PASSED_TESTS=($passed)"
        }
        "aspen" => {
            let ctx = (resolve_run_ctx $stdin_text)
            for name in ["build-graph.json", "cairn-readiness.json", "ci-steps.json", "merge-train.json"] {
                let p = ($ctx.run_dir | path join $name)
                if not ($p | path exists) { error make { msg: $"fail-closed: missing receipt ($p)" } }
                let rec = (open $p)
                if ($rec.run_id != $ctx.meta.run_id) or ($rec.candidate_commit != $ctx.meta.candidate_commit) {
                    error make { msg: $"fail-closed: receipt ($name) identity mismatch" }
                }
            }
            let bg = (open ($ctx.run_dir | path join "build-graph.json"))
            let cr = (open ($ctx.run_dir | path join "cairn-readiness.json"))
            let ci = (open ($ctx.run_dir | path join "ci-steps.json"))
            let mt = (open ($ctx.run_dir | path join "merge-train.json"))
            let prereqs_ok = (
                ($bg.exit_code == 0)
                and ($cr.cairn_status_rc == 0)
                and ($cr.change_graph_rc == 0)
                and ($cr.readiness_rc == 0)
                and ($cr.adapter_cairn_test_rc == 0)
                and ($ci.verdict == "PASS")
                and ($mt.speculative_train_rc == 0)
                and (($mt.speculative_train_passed? | default 0) > 0)
                and ($mt.fleet_delivery_rc == 0)
                and (($mt.fleet_delivery_passed? | default 0) > 0)
            )
            if not $prereqs_ok {
                "FACTORY_VERDICT=FAIL\nscope=contract_gate\nreason=prerequisite_stage_failed\n" | save -f ($ctx.run_dir | path join "FACTORY_VERDICT.txt")
                print "FACTORY_VERDICT=FAIL"
                print --stderr "fail-closed: one or more prerequisite stage receipts did not pass"
                exit 1
            }
            let r1 = (^cargo test --locked -p kiln-adapter-aspen -p kiln-aspen-extension | complete)
            assert_candidate_matches $ctx.meta.candidate_commit
            { run_id: $ctx.meta.run_id, candidate_commit: $ctx.meta.candidate_commit, scope: "adapter_contract_tests", aspen_extension_rc: $r1.exit_code } | to json | save -f ($ctx.run_dir | path join "aspen-adapter-contracts.json")
            if $r1.exit_code != 0 {
                "FACTORY_VERDICT=FAIL\nscope=contract_gate\n" | save -f ($ctx.run_dir | path join "FACTORY_VERDICT.txt")
                print "FACTORY_VERDICT=FAIL"
                exit 1
            }
            let body = $"FACTORY_VERDICT=PASS\nrun_id=($ctx.meta.run_id)\nscope=contract_gate\nbuild_graph_tests=PASS\ncairn_adapter_check=PASS\ncairn_readiness_status=($cr.readiness_status)\nci_realization_tests=PASS\nmerge_train_contract_tests=PASS\naspen_molten_adapter_contracts=PASS\n"
            $body | save -f ($ctx.run_dir | path join "FACTORY_VERDICT.txt")
            print -n $body
        }
        _ => { error make { msg: $"unknown factory-loop stage: ($stage)" } }
    }
}
