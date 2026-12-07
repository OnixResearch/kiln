# Node 4 (Arm 3) of workflows/kiln-100x-verify.ncl: Storage migration & control-plane benchmarks.
# Zero Python, zero POSIX.
# r[impl kiln.assurance.control_plane_benchmarks]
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

def main [] {
    let stdin_text = ($in | default "")
    let ctx = (resolve_ctx $stdin_text)
    cd $ctx.meta.repo_root

    let bench_report_path = ($ctx.run_dir | path join "control-plane-bench.json")
    let bench_res = (^nu ($ctx.meta.repo_root | path join "benchmarks" "control-plane" "run.nu") --out $bench_report_path --json | complete)
    let unit_res = (^cargo test --locked -p kiln-sim --bin kiln-control-plane-bench | complete)

    let report_exists = ($bench_report_path | path exists)
    let report_digest = if $report_exists {
        (open $bench_report_path | get -o report_digest | default "")
    } else {
        ""
    }
    let report_verdict = if $report_exists {
        (open $bench_report_path | get -o verdict | default "")
    } else {
        ""
    }

    let ok = (
        ($bench_res.exit_code == 0)
        and ($unit_res.exit_code == 0)
        and $report_exists
        and ($report_verdict == "PASS")
        and (not ($report_digest | is-empty))
    )
    let rc = if $ok { 0 } else { 1 }
    let status = if $ok { "PASS" } else { "FAIL" }
    let tail = ($"($bench_res.stderr)\n($unit_res.stdout)($unit_res.stderr)" | lines | last 60 | str join "\n")

    {
        schema: "kiln.verify-100x.arm-receipt.v1"
        arm: "arm_benchmarks"
        run_id: $ctx.meta.run_id
        candidate_commit: $ctx.meta.candidate_commit
        bench_rc: $bench_res.exit_code
        unit_rc: $unit_res.exit_code
        report_path: $bench_report_path
        report_digest: $report_digest
        report_verdict: $report_verdict
        exit_code: $rc
        status: $status
        tail: $tail
    } | to json | save --force ($ctx.run_dir | path join "arm-benchmarks.json")

    print $"VERIFY_100X_RUN_DIR=($ctx.run_dir)"
    print $"ARM_BENCHMARKS=($status)"
}
