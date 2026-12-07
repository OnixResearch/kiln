# Node 3 of workflows/kiln-distributed-aspen.ncl:
# Fail-closed verdict & schema verifier emitting DISTRIBUTED_ASPEN_VERDICT=PASS|FAIL.
# Independently re-verifies all artifact schemas, candidate commit & run_id bindings,
# cryptographic digests, bounded dry-run safety invariants, and admission status.
# Pure Nushell (zero Python, zero POSIX).
# r[impl kiln.aspen_molten.lattice_elastic_autoscale]
# r[impl kiln.orch.lattice_aspen_loops]

def canonicalize [val: any] {
    let ty = ($val | describe | split row "<" | first)
    match $ty {
        "record" => {
            if ($val | is-empty) {
                {}
            } else {
                $val | transpose k v | sort-by k | each {|row| { k: $row.k, v: (canonicalize $row.v) } } | transpose --header-row --as-record
            }
        }
        "list" | "table" => {
            $val | each {|item| canonicalize $item }
        }
        _ => $val
    }
}

def canonical_sha256 [val: any] {
    canonicalize $val | to json --raw | hash sha256
}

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
        | parse -r 'DISTRIBUTED_ASPEN_RUN_DIR=(?P<dir>[^\s"\\]+)'
        | get dir
        | uniq
    )
    if ($matches | length) != 1 {
        print "DISTRIBUTED_ASPEN_VERDICT=FAIL"
        print --stderr $"fail-closed: expected exactly 1 unique DISTRIBUTED_ASPEN_RUN_DIR on stdin, got ($matches | to json -r)"
        exit 1
    }
    let run_dir = ($matches | first)
    let meta_path = ($run_dir | path join "run-meta.json")
    let snap_path = ($run_dir | path join "snapshot.json")
    let plan_path = ($run_dir | path join "plan.json")
    let receipt_path = ($run_dir | path join "realization-receipt.json")
    let verdict_txt = ($run_dir | path join "distributed-aspen.verdict")
    let verdict_json = ($run_dir | path join "distributed-aspen-verdict.json")

    mut errors = []
    for req_path in [$meta_path, $snap_path, $plan_path, $receipt_path] {
        if not ($req_path | path exists) {
            $errors = ($errors | append $"missing_artifact: ($req_path)")
        }
    }
    if not ($errors | is-empty) {
        "DISTRIBUTED_ASPEN_VERDICT=FAIL\n" | save --force $verdict_txt
        print $"DISTRIBUTED_ASPEN_RUN_DIR=($run_dir)"
        print "DISTRIBUTED_ASPEN_VERDICT=FAIL"
        print --stderr $"fail-closed: ($errors | to json -r)"
        exit 1
    }

    let meta = (open $meta_path)
    let snap = (open $snap_path)
    let plan = (open $plan_path)
    let receipt = (open $receipt_path)

    cd $meta.repo_root
    let live_commit = (resolve_candidate_commit)
    if ($live_commit | is-empty) or ($live_commit != ($meta.candidate_commit? | default "")) {
        $errors = ($errors | append $"candidate_commit_drift: live=($live_commit) bound=($meta.candidate_commit? | default '')")
    }

    # Schema checks
    if ($meta.schema? | default "") != "kiln.distributed-aspen.run-meta.v1" {
        $errors = ($errors | append "invalid_schema: run-meta.json")
    }
    if ($snap.schema? | default "") != "kiln.distributed-aspen.snapshot.v1" {
        $errors = ($errors | append "invalid_schema: snapshot.json")
    }
    if ($plan.schema? | default "") != "kiln.distributed-aspen.plan.v1" {
        $errors = ($errors | append "invalid_schema: plan.json")
    }
    if ($receipt.schema? | default "") != "kiln.distributed-aspen.realization-receipt.v1" {
        $errors = ($errors | append "invalid_schema: realization-receipt.json")
    }

    # Run ID and commit binding across all stages
    for doc_pair in [
        { name: "snapshot", doc: $snap }
        { name: "plan", doc: $plan }
        { name: "receipt", doc: $receipt }
    ] {
        if ($doc_pair.doc.run_id? | default "") != $meta.run_id {
            $errors = ($errors | append $"run_id_mismatch: ($doc_pair.name)")
        }
        if ($doc_pair.doc.candidate_commit? | default "") != $meta.candidate_commit {
            $errors = ($errors | append $"candidate_commit_mismatch: ($doc_pair.name)")
        }
    }

    # Cryptographic digest integrity checks
    let snap_sha = (canonical_sha256 $snap.payload)
    let plan_sha = (canonical_sha256 $plan.payload)
    let receipt_sha = (canonical_sha256 $receipt.payload)
    if $snap_sha != ($snap.payload_sha256? | default "") {
        $errors = ($errors | append "digest_mismatch: snapshot.payload_sha256")
    }
    if $plan_sha != ($plan.plan_sha256? | default "") {
        $errors = ($errors | append "digest_mismatch: plan.plan_sha256")
    }
    if $receipt_sha != ($receipt.receipt_sha256? | default "") {
        $errors = ($errors | append "digest_mismatch: receipt.receipt_sha256")
    }
    if ($plan.snapshot_payload_sha256? | default "") != $snap_sha {
        $errors = ($errors | append "binding_mismatch: plan.snapshot_payload_sha256")
    }
    if ($receipt.payload.plan_sha256? | default "") != $plan_sha {
        $errors = ($errors | append "binding_mismatch: receipt.payload.plan_sha256")
    }
    let blake3_hash = ($receipt.receipt_hash? | default "")
    if not ($blake3_hash | is-empty) {
        let hex_only = ($blake3_hash | str replace --regex '^blake3:' '')
        if not ($hex_only =~ '^[0-9a-f]{64}$') {
            $errors = ($errors | append $"invalid_blake3_receipt_hash: ($blake3_hash)")
        }
    }

    # Safety invariant: non-live runs must never mutate hosts
    if ($meta.mode != "live") and (($receipt.payload.applied? | default false) or (($receipt.payload.mutations_attempted? | default 0) > 0)) {
        $errors = ($errors | append "safety_violation: non-live run attempted host mutation")
    }

    # Multi-host coverage invariant: britton-desktop, aspen3, aspen1 all evaluated
    let evaluated_hosts = ($plan.payload.scale_decisions? | default [] | get -o host | default [])
    for required_host in ["britton-desktop", "aspen3", "aspen1"] {
        if not ($required_host in $evaluated_hosts) {
            $errors = ($errors | append $"missing_evaluated_host: ($required_host)")
        }
    }

    # Admission and realization checks
    let plan_violations = ($plan.payload.violations? | default [])
    if ($plan.payload.status? | default "") != "ADMITTED" {
        $errors = ($errors | append $"plan_not_admitted: status=($plan.payload.status? | default '')")
    }
    if not ($plan_violations | is-empty) {
        for v in $plan_violations {
            $errors = ($errors | append $"plan_violation: ($v)")
        }
    }
    let r_status = ($receipt.payload.status? | default "")
    if not ($r_status in ["DRY_RUN_SEALED", "APPLIED"]) {
        $errors = ($errors | append $"realization_not_sealed: status=($r_status)")
    }

    let ok = ($errors | is-empty)
    let verdict = if $ok { "PASS" } else { "FAIL" }

    {
        schema: "kiln.distributed-aspen.verdict.v1"
        run_id: $meta.run_id
        candidate_commit: $meta.candidate_commit
        mode: $meta.mode
        scenario: $meta.scenario
        verdict: $verdict
        plan_status: ($plan.payload.status? | default "")
        realization_status: $r_status
        total_estimated_hourly_cents: ($plan.payload.total_estimated_hourly_cents? | default 0)
        cluster_max_hourly_budget_cents: ($plan.payload.cluster_max_hourly_budget_cents? | default 0)
        evaluated_hosts: $evaluated_hosts
        receipt_sha256: $receipt_sha
        receipt_blake3: $blake3_hash
        errors: $errors
    } | to json | save --force $verdict_json

    $"DISTRIBUTED_ASPEN_VERDICT=($verdict)\n" | save --force $verdict_txt

    print $"DISTRIBUTED_ASPEN_RUN_DIR=($run_dir)"
    print $"DISTRIBUTED_ASPEN_VERDICT=($verdict)"
    if not $ok {
        print --stderr $"fail-closed: distributed-aspen verdict FAIL errors=($errors | to json -r)"
        exit 1
    }
}
