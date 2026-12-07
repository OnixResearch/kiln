# Node 0 of workflows/kiln-100x-verify.ncl: Preflight & candidate commit binding.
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
    error make { msg: "fail-closed: unable to resolve candidate commit via jj or git" }
}

def main [] {
    let repo_root = ($env.KILN_REPO_ROOT? | default (pwd) | str trim)
    cd $repo_root

    let commit = (resolve_candidate_commit)
    let run_id = $"verify-100x-(date now | format date '%Y%m%dT%H%M%S%f')-($nu.pid)"
    let base_dir = ($env.VERIFY_100X_RUN_BASE? | default ($repo_root | path join "target" "verify-100x") | str trim)
    let run_dir = ($env.VERIFY_100X_RUN_DIR? | default ($base_dir | path join $run_id) | str trim)
    mkdir $run_dir

    # Enforce zero .py/.sh files under benchmarks/control-plane and workflows/scripts/verify-100x-*.
    let forbidden = (
        glob "benchmarks/control-plane/**/*.{py,sh}"
        | append (glob "workflows/scripts/verify-100x-*.{py,sh}")
    )
    if not ($forbidden | is-empty) {
        error make { msg: $"fail-closed: forbidden Python/POSIX files detected: ($forbidden | to json -r)" }
    }

    let started_ms = ((date now | into int) // 1000000)
    {
        schema: "kiln.verify-100x.run-meta.v1"
        run_id: $run_id
        candidate_commit: $commit
        run_dir: $run_dir
        repo_root: $repo_root
        started_epoch_ms: $started_ms
    } | to json | save --force ($run_dir | path join "run-meta.json")

    print $"VERIFY_100X_RUN_DIR=($run_dir)"
    print $"VERIFY_100X_RUN_ID=($run_id)"
    print "VERIFY_100X_PREFLIGHT=PASS"
}
