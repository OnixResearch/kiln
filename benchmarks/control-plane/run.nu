# Pure Nushell runner for deterministic Kiln control-plane & CI benchmarks.
# Zero Python, zero POSIX.
# r[impl kiln.assurance.control_plane_benchmarks]
# r[impl kiln.assurance.control_plane_benchmarks.scenario]

def run_nickel [repo_root: string, args: list<string>] {
    let direct = (which nickel | get -o 0.path | default "")
    if not ($direct | is-empty) {
        ^$direct ...$args | complete
    } else {
        let mantle_shell = ($repo_root | path join "scripts" "mantle_shell.nu")
        ^nu $mantle_shell --repo-root $repo_root --exec nickel ...$args | complete
    }
}

def main [
    --out: string = ""
    --cohort: string = ""
    --json
    --release  # build and run the optimized profile (release floors apply)
] {
    let profile_args = if $release { ["--release"] } else { [] }
    let repo_root = ($env.KILN_REPO_ROOT? | default (pwd) | str trim)
    cd $repo_root

    let bench_dir = ($repo_root | path join "benchmarks" "control-plane")
    let contract_ncl = ($bench_dir | path join "contract.ncl")
    let cohort_ncl = if ($cohort | is-empty) {
        $bench_dir | path join "cohort.ncl"
    } else {
        $cohort | path expand
    }
    let report_contract_ncl = ($bench_dir | path join "report-contract.ncl")

    for f in [$contract_ncl, $cohort_ncl, $report_contract_ncl] {
        if not ($f | path exists) {
            error make { msg: $"missing required Nickel contract: ($f)" }
        }
        let tc = (run_nickel $repo_root ["typecheck", $f])
        if $tc.exit_code != 0 {
            error make { msg: $"nickel typecheck failed for ($f): ($tc.stderr)" }
        }
    }

    let exported = (run_nickel $repo_root ["export", "--format", "json", $cohort_ncl])
    if $exported.exit_code != 0 {
        error make { msg: $"nickel export failed for ($cohort_ncl): ($exported.stderr)" }
    }

    let work_dir = (mktemp -d -t "kiln-cp-bench-XXXXXX" | str trim)
    let cohort_json = ($work_dir | path join "cohort.json")
    let report_json = if ($out | is-empty) {
        $work_dir | path join "report.json"
    } else {
        let expanded = ($out | path expand)
        mkdir ($expanded | path dirname)
        $expanded
    }
    $exported.stdout | save --force $cohort_json

    let mantle_shell = ($repo_root | path join "scripts" "mantle_shell.nu")
    let bench_bin = ($env.KILN_BENCH_BIN? | default "" | str trim)
    let bench_res = if not ($bench_bin | is-empty) {
        ^$bench_bin --cohort $cohort_json --out $report_json --json | complete
    } else {
        let cargo_direct = (which cargo | get -o 0.path | default "")
        if not ($cargo_direct | is-empty) {
            ^$cargo_direct run ...$profile_args --locked -p kiln-sim --bin kiln-control-plane-bench -- --cohort $cohort_json --out $report_json --json | complete
        } else {
            ^nu $mantle_shell --repo-root $repo_root --exec cargo run ...$profile_args --locked -p kiln-sim --bin kiln-control-plane-bench -- --cohort $cohort_json --out $report_json --json | complete
        }
    }
    if $bench_res.exit_code != 0 {
        rm -rf $work_dir
        error make { msg: $"kiln-control-plane-bench failed \(rc=($bench_res.exit_code)\): ($bench_res.stderr)" }
    }

    if not ($report_json | path exists) {
        rm -rf $work_dir
        error make { msg: $"benchmark runner did not emit report at ($report_json)" }
    }

    # Validate the emitted JSON report against benchmarks/control-plane/report-contract.ncl via nickel eval.
    let validate_ncl = ($work_dir | path join "validate-report.ncl")
    let raw_report = (open --raw $report_json)
    let raw_json_literal = ($raw_report | to json)
    let validate_src = $"let Contract = import \"($report_contract_ncl)\" in\nlet Raw = ($raw_json_literal) in\n\(std.deserialize 'Json Raw\) | Contract.Report\n"
    $validate_src | save --force $validate_ncl

    let eval_res = (run_nickel $repo_root ["eval", $validate_ncl])
    if $eval_res.exit_code != 0 {
        rm -rf $work_dir
        error make { msg: $"fail-closed: report failed report-contract.ncl validation: ($eval_res.stderr)" }
    }

    # Re-verify the BLAKE3 report_digest seal via the Rust binary.
    let seal_res = if not ($bench_bin | is-empty) {
        ^$bench_bin --verify-report $report_json | complete
    } else {
        let cargo_direct = (which cargo | get -o 0.path | default "")
        if not ($cargo_direct | is-empty) {
            ^$cargo_direct run ...$profile_args --locked -p kiln-sim --bin kiln-control-plane-bench -- --verify-report $report_json | complete
        } else {
            ^nu $mantle_shell --repo-root $repo_root --exec cargo run ...$profile_args --locked -p kiln-sim --bin kiln-control-plane-bench -- --verify-report $report_json | complete
        }
    }
    if $seal_res.exit_code != 0 {
        rm -rf $work_dir
        error make { msg: $"fail-closed: report BLAKE3 seal verification failed: ($seal_res.stderr)" }
    }

    let report = ($raw_report | from json)
    if ($out | is-empty) {
        rm -rf $work_dir
    } else {
        rm -rf $work_dir
    }

    if $json {
        print $raw_report
    } else {
        let tier16 = ($report.sse_fanout.tiers | where subscribers == 16 | get -o 0)
        let tier64 = ($report.sse_fanout.tiers | where subscribers == 64 | get -o 0)
        print $"CONTROL_PLANE_BENCH_VERDICT=($report.verdict)"
        print $"report_digest=($report.report_digest)"
        print $"profile=($report.build_profile)"
        print $"claims: ($report.claims.ops_per_sec) ops/s p50=($report.claims.p50_us)us p99=($report.claims.p99_us)us | row_delta=($report.claims.row_delta_writes_per_touch) writes/touch | ratio=($report.claims.row_delta_ratio_vs_full_rewrite) | legacy_blobs=($report.claims.legacy_blob_rows_written)"
        print $"log_ingest: ($report.log_ingest.chunks_per_sec) chunks/s \(($report.log_ingest.mib_per_sec) MiB/s\) p50=($report.log_ingest.p50_us)us p99=($report.log_ingest.p99_us)us | rows=($report.log_ingest.persisted_run_log_rows) | batch=($report.log_ingest.batch_commit_chunks)"
        print $"snapshot_reads: ($report.snapshot_reads.read_ops_per_sec) reads/s p50=($report.snapshot_reads.p50_us)us p99=($report.snapshot_reads.p99_us)us | hit_ratio=($report.snapshot_reads.cache_hit_ratio) | invalidation_ok=($report.snapshot_reads.invalidation_ok)"
        if $tier16 != null {
            print $"sse_fanout[16]: p50=($tier16.p50_us)us p95=($tier16.p95_us)us p99=($tier16.p99_us)us | ($tier16.deliveries_per_sec) deliveries/s"
        }
        if $tier64 != null {
            print $"sse_fanout[64]: p50=($tier64.p50_us)us p95=($tier64.p95_us)us p99=($tier64.p99_us)us | ($tier64.deliveries_per_sec) deliveries/s"
        }
        print $"affected_slice: ($report.affected_slice.plans_per_sec) plans/s | targets=($report.affected_slice.affected_targets_per_iteration) | steps=($report.affected_slice.admitted_steps_per_iteration)"
    }
}
