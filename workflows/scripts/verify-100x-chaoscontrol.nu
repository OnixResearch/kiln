# Node 3 (Arm 2) of workflows/kiln-100x-verify.ncl: Real-shell ChaosControl verification.
# Zero Python, zero POSIX.
# r[impl kiln.assurance.control_plane_benchmarks.scenario]

def resolve_candidate_commit [] {
    let jj_res = (^jj log -r "@" -n 1 --no-graph -T "commit_id" | complete)
    if ($jj_res.exit_code == 0) and (not ($jj_res.stdout | str trim | is-empty)) {
        return ($jj_res.stdout | str trim)
    }
    let git_res = (^git rev-parse HEAD | complete)
    if ($git_res.exit_code == 0) and (not ($git_res.stdout | str trim | is-empty)) {
        return ($git_res.stdout | str trim)
    }
    ""
}

def resolve_ctx [stdin_text: string] {
    let matches = (
        $stdin_text
        | parse -r 'VERIFY_100X_RUN_DIR=(?P<dir>[^\s"\\]+)'
        | get dir
        | uniq
    )
    if ($matches | length) != 1 {
        error make { msg: $"fail-closed: expected exactly 1 VERIFY_100X_RUN_DIR on stdin, got ($matches | to json -r)" }
    }
    let run_dir = ($matches | first)
    let meta = (open ($run_dir | path join "run-meta.json"))
    let live = (resolve_candidate_commit)
    if ($live | is-empty) or ($live != $meta.candidate_commit) {
        error make { msg: $"fail-closed: live commit ($live) != bound candidate ($meta.candidate_commit)" }
    }
    { run_dir: $run_dir, meta: $meta }
}

def count_passed_tests [stdout: string] {
    let counts = (
        $stdout
        | lines
        | where {|l| $l | str starts-with "test result: ok." }
        | each {|l|
            let parts = ($l | parse -r 'test result: ok\. (?P<n>\d+) passed')
            if ($parts | is-empty) { 0 } else { $parts | first | get n | into int }
        }
    )
    if ($counts | is-empty) { 0 } else { $counts | math sum }
}

def main [] {
    let stdin_text = ($in | default "")
    let ctx = (resolve_ctx $stdin_text)
    cd $ctx.meta.repo_root

    let manifest = ($ctx.meta.repo_root | path join "verification" "chaoscontrol" "Cargo.toml")
    if not ($manifest | path exists) {
        error make { msg: $"fail-closed: missing ChaosControl manifest ($manifest)" }
    }

    let res = (^cargo test --manifest-path $manifest --locked | complete)
    let passed = (count_passed_tests $res.stdout)
    let rc = if ($res.exit_code == 0) and ($passed > 0) { 0 } else { 1 }
    let status = if $rc == 0 { "PASS" } else { "FAIL" }
    let tail = ($"($res.stdout)($res.stderr)" | lines | last 60 | str join "\n")

    {
        schema: "kiln.verify-100x.arm-receipt.v1"
        arm: "arm_chaoscontrol"
        run_id: $ctx.meta.run_id
        candidate_commit: $ctx.meta.candidate_commit
        manifest: $manifest
        tests_passed: $passed
        cargo_rc: $res.exit_code
        exit_code: $rc
        status: $status
        tail: $tail
    } | to json | save --force ($ctx.run_dir | path join "arm-chaoscontrol.json")

    print $"VERIFY_100X_RUN_DIR=($ctx.run_dir)"
    print $"ARM_CHAOSCONTROL=($status)"
}
