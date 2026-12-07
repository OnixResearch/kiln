# Node 1 (Arm 0) of workflows/kiln-100x-verify.ncl: Octet / Clippy / Conformance & Aspen smoke.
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

def main [] {
    let stdin_text = ($in | default "")
    let ctx = (resolve_ctx $stdin_text)
    cd $ctx.meta.repo_root

    let octet_bin = (which cargo-octet | get -o 0.path | default "")
    let octet_res = if not ($octet_bin | is-empty) {
        ^cargo octet check | complete
    } else {
        ^cargo clippy --locked --workspace --all-targets -- -D warnings | complete
    }
    let conf_res = (^cargo test --locked -p kiln-conformance | complete)
    let aspen_res = (^cargo test --locked -p kiln-adapter-aspen | complete)

    let rc = if $octet_res.exit_code != 0 {
        $octet_res.exit_code
    } else if $conf_res.exit_code != 0 {
        $conf_res.exit_code
    } else {
        $aspen_res.exit_code
    }

    let status = if $rc == 0 { "PASS" } else { "FAIL" }
    let tail = (
        $"($octet_res.stdout)($octet_res.stderr)\n($conf_res.stdout)($conf_res.stderr)\n($aspen_res.stdout)($aspen_res.stderr)"
        | lines
        | last 60
        | str join "\n"
    )
    {
        schema: "kiln.verify-100x.arm-receipt.v1"
        arm: "arm_conformance"
        run_id: $ctx.meta.run_id
        candidate_commit: $ctx.meta.candidate_commit
        octet_tool: (if not ($octet_bin | is-empty) { "cargo-octet" } else { "cargo-clippy" })
        octet_rc: $octet_res.exit_code
        conformance_rc: $conf_res.exit_code
        aspen_smoke_rc: $aspen_res.exit_code
        exit_code: $rc
        status: $status
        tail: $tail
    } | to json | save --force ($ctx.run_dir | path join "arm-conformance.json")

    print $"VERIFY_100X_RUN_DIR=($ctx.run_dir)"
    print $"ARM_CONFORMANCE=($status)"
}
