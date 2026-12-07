# Node 6 of workflows/kiln-100x-verify.ncl: Fail-closed VERIFY_100X_VERDICT fan-in gate.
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

def main [] {
    let stdin_text = ($in | default "")
    let matches = (
        $stdin_text
        | parse -r 'VERIFY_100X_RUN_DIR=(?P<dir>[^\s"\\]+)'
        | get dir
        | uniq
    )
    if ($matches | length) != 1 {
        print "VERIFY_100X_VERDICT=FAIL"
        print --stderr $"fail-closed: expected exactly 1 unique VERIFY_100X_RUN_DIR on stdin, got ($matches | to json -r)"
        exit 1
    }
    let run_dir = ($matches | first)
    let meta_path = ($run_dir | path join "run-meta.json")
    let verdict_txt = ($run_dir | path join "verify-100x.verdict")
    let verdict_json = ($run_dir | path join "verify-100x-verdict.json")

    if not ($meta_path | path exists) {
        "VERIFY_100X_VERDICT=FAIL\n" | save --force $verdict_txt
        print "VERIFY_100X_VERDICT=FAIL"
        print --stderr $"fail-closed: missing ($meta_path)"
        exit 1
    }
    let meta = (open $meta_path)
    cd $meta.repo_root
    let live_commit = (resolve_candidate_commit)
    if ($live_commit | is-empty) or ($live_commit != $meta.candidate_commit) {
        "VERIFY_100X_VERDICT=FAIL\n" | save --force $verdict_txt
        print "VERIFY_100X_VERDICT=FAIL"
        print --stderr $"fail-closed: live commit ($live_commit) != bound candidate ($meta.candidate_commit)"
        exit 1
    }

    let required_arms = [
        { arm: "arm_conformance", file: "arm-conformance.json" }
        { arm: "arm_diff_parity", file: "arm-diff-parity.json" }
        { arm: "arm_chaoscontrol", file: "arm-chaoscontrol.json" }
        { arm: "arm_benchmarks", file: "arm-benchmarks.json" }
    ]

    let arm_results = ($required_arms | each {|spec|
        let p = ($run_dir | path join $spec.file)
        if not ($p | path exists) {
            { arm: $spec.arm, ok: false, reason: $"missing receipt ($p)" }
        } else {
            let rec = (open $p)
            let bound = (
                (($rec.run_id? | default "") == $meta.run_id)
                and (($rec.candidate_commit? | default "") == $meta.candidate_commit)
                and (($rec.arm? | default "") == $spec.arm)
            )
            let passed = ($bound and (($rec.exit_code? | default 1) == 0) and (($rec.status? | default "") == "PASS"))
            let reason = if not $bound {
                "receipt run_id/candidate_commit/arm binding mismatch"
            } else if not $passed {
                $"arm exited non-zero \(exit_code=($rec.exit_code? | default (-1))\)"
            } else {
                "ok"
            }
            { arm: $spec.arm, ok: $passed, reason: $reason }
        }
    })

    # Independently verify the bound control-plane benchmark report file.
    let bench_report_path = ($run_dir | path join "control-plane-bench.json")
    let bench_arm_path = ($run_dir | path join "arm-benchmarks.json")
    let bench_ok = if ($bench_report_path | path exists) and ($bench_arm_path | path exists) {
        let rep = (open $bench_report_path)
        let arm_rec = (open $bench_arm_path)
        (
            (($rep.schema? | default "") == "kiln.control-plane.benchmark-report.v1")
            and (($rep.verdict? | default "") == "PASS")
            and (($rep.report_digest? | default "") == ($arm_rec.report_digest? | default ""))
            and (not (($rep.report_digest? | default "") | is-empty))
        )
    } else {
        false
    }

    let failed_arms = ($arm_results | where {|r| not $r.ok })
    let all_ok = (($failed_arms | is-empty) and $bench_ok)
    let verdict = if $all_ok { "PASS" } else { "FAIL" }

    {
        schema: "kiln.verify-100x.verdict.v1"
        run_id: $meta.run_id
        candidate_commit: $meta.candidate_commit
        verdict: $verdict
        benchmark_report_bound: $bench_ok
        arms: $arm_results
    } | to json | save --force $verdict_json
    $"VERIFY_100X_VERDICT=($verdict)\n" | save --force $verdict_txt

    print $"VERIFY_100X_RUN_DIR=($run_dir)"
    print $"VERIFY_100X_VERDICT=($verdict)"
    if not $all_ok {
        print --stderr $"fail-closed: verify-100x failed arms=($failed_arms | to json -r) bench_ok=($bench_ok)"
        exit 1
    }
}
