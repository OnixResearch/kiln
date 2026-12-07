# Node 2 of workflows/kiln-distributed-aspen.ncl:
# Emit digest-sealed Aspen/Molten realization plan and dispatch handoff receipt.
# Dry-run by default: refuses live host mutation unless DISTRIBUTED_ASPEN_MODE=live,
# DISTRIBUTED_ASPEN_APPLY=true, and DISTRIBUTED_ASPEN_OPERATOR_CONFIRM=I_ACCEPT_LIVE_MUTATION.
# Refuses realization fail-closed whenever plan.status != ADMITTED.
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

def resolve_ctx [stdin_text: string] {
    let matches = (
        $stdin_text
        | parse -r 'DISTRIBUTED_ASPEN_RUN_DIR=(?P<dir>[^\s"\\]+)'
        | get dir
        | uniq
    )
    if ($matches | length) != 1 {
        error make { msg: $"fail-closed: expected exactly 1 DISTRIBUTED_ASPEN_RUN_DIR on stdin, got ($matches | to json -r)" }
    }
    let run_dir = ($matches | first)
    let meta = (open ($run_dir | path join "run-meta.json"))
    cd $meta.repo_root
    let live = (resolve_candidate_commit)
    if ($live | is-empty) or ($live != $meta.candidate_commit) {
        error make { msg: $"fail-closed: live commit ($live) != bound candidate ($meta.candidate_commit)" }
    }
    { run_dir: $run_dir, meta: $meta }
}

def resolve_kiln_bin [repo_root: string] {
    let env_target = ($env.CARGO_TARGET_DIR? | default "" | str trim)
    let candidates = [
        (if ($env_target | is-empty) { "" } else { $env_target | path join "debug" "kiln" })
        ($env.HOME | path join ".cargo-target" "debug" "kiln")
        ($repo_root | path join "target" "debug" "kiln")
        (which kiln | get -o 0.path | default "")
    ]
    for candidate in $candidates {
        if (not ($candidate | is-empty)) and ($candidate | path exists) {
            return $candidate
        }
    }
    ""
}

def main [] {
    let stdin_text = ($in | default "")
    let ctx = (resolve_ctx $stdin_text)
    let run_dir = $ctx.run_dir
    let meta = $ctx.meta
    cd $meta.repo_root

    let snap = (open ($run_dir | path join "snapshot.json"))
    let plan = (open ($run_dir | path join "plan.json"))

    if ($plan.run_id != $meta.run_id) or ($plan.candidate_commit != $meta.candidate_commit) {
        error make { msg: "fail-closed: plan identity mismatch" }
    }
    let recomputed_plan_sha = (canonical_sha256 $plan.payload)
    if $recomputed_plan_sha != $plan.plan_sha256 {
        error make { msg: "fail-closed: plan_sha256 integrity mismatch" }
    }
    if $plan.snapshot_payload_sha256 != $snap.payload_sha256 {
        error make { msg: "fail-closed: plan/snapshot digest binding mismatch" }
    }

    let apply_requested = (($env.DISTRIBUTED_ASPEN_APPLY? | default "false" | str trim) == "true")
    let operator_confirm = (($env.DISTRIBUTED_ASPEN_OPERATOR_CONFIRM? | default "" | str trim) == "I_ACCEPT_LIVE_MUTATION")
    let operator_opt_in = ($apply_requested and $operator_confirm and ($meta.mode == "live"))

    mut status = "DRY_RUN_SEALED"
    mut applied = false
    mut mutations_attempted = 0
    mut reason = "dry_run_default_no_live_host_mutation"
    mut handoff_actions = []
    mut apply_errors = []

    if $plan.payload.status != "ADMITTED" {
        $status = "REFUSED"
        $applied = false
        $mutations_attempted = 0
        $reason = "plan_rejected_fail_closed"
    } else {
        let coord = $plan.payload.molten_coordination
        for entry in $plan.payload.scale_decisions {
            let action = $entry.action
            if $action in ["scale_up", "scale_down"] {
                let dec = $entry.decision
                $handoff_actions = ($handoff_actions | append {
                    kind: "microvm_pool_scale"
                    host: $entry.host
                    pool_id: $entry.pool_id
                    action: $action
                    delta: ($dec.delta? | default 0)
                    current_workers: ($dec.current_workers? | default 0)
                    target_workers: ($dec.target_workers? | default 0)
                    raft_term: ($coord.raft_term? | default 0)
                    fence_epoch: ($coord.fence_epoch? | default 0)
                    dry_run: (not $operator_opt_in)
                })
            }
        }
        for unit in ($plan.payload.placement_plan.units? | default []) {
            $handoff_actions = ($handoff_actions | append {
                kind: "molten_placement_handoff"
                destination: $unit.destination
                attempt: $unit.attempt
                fence: $unit.fence
                scope: $unit.scope
                placement_identity: $plan.payload.placement_plan.identity
                dry_run: (not $operator_opt_in)
            })
        }

        if $operator_opt_in {
            let server = ($env.KILN_FLEET_SERVER? | default "" | str trim)
            let kiln_fleet = $plan.payload.planner_binary
            let host_map = $snap.payload.hosts
            for entry in $plan.payload.scale_decisions {
                if $entry.action in ["scale_up", "scale_down"] {
                    let host = ($host_map | where {|h| $h.host == $entry.host } | first)
                    $mutations_attempted = ($mutations_attempted + 1)
                    let apply_res = (^$kiln_fleet scale-apply
                        --server $server
                        --pool $"($host.pool_id)"
                        --provider $"($host.provider)"
                        --min $"($host.min_workers)"
                        --max $"($host.max_workers)"
                        --queue $"($host.queue_depth)"
                        --active $"($host.active_workers)"
                        --idle $"($host.idle_workers)"
                        --draining $"($host.draining_workers? | default 0)"
                        --pressure $"($host.pressure_permille? | default 0)"
                        --target-queue $"($host.target_queue_per_worker? | default 1)"
                        --max-step $"($host.max_scale_step? | default 4)"
                        --up-cooldown-ms $"($host.scale_up_cooldown_ms? | default 60000)"
                        --down-cooldown-ms $"($host.scale_down_cooldown_ms? | default 300000)"
                        --unit-cost-cents $"($host.unit_cost_cents_per_hour? | default 0)"
                        --budget-cents $"($host.max_hourly_budget_cents? | default 0)"
                        | complete)
                    if $apply_res.exit_code != 0 {
                        $apply_errors = ($apply_errors | append $"scale_apply_failed: host=($entry.host) ($apply_res.stderr | str trim)")
                    }
                }
            }
            if ($apply_errors | is-empty) {
                $status = "APPLIED"
                $applied = true
                $reason = "operator_opt_in_live_scale_applied"
            } else {
                $status = "APPLY_FAILED"
                $applied = false
                $reason = "live_scale_apply_error"
            }
        }
    }

    let realization_plan = {
        schema: "kiln.distributed-aspen.realization-plan.v1"
        run_id: $meta.run_id
        candidate_commit: $meta.candidate_commit
        plan_sha256: $plan.plan_sha256
        mode: $meta.mode
        operator_opt_in: $operator_opt_in
        handoff_actions: $handoff_actions
    }
    $realization_plan | to json | save --force ($run_dir | path join "realization-plan.json")

    let receipt_payload = {
        mode: $meta.mode
        scenario: $meta.scenario
        status: $status
        applied: $applied
        operator_opt_in: $operator_opt_in
        mutations_attempted: $mutations_attempted
        reason: $reason
        plan_sha256: $plan.plan_sha256
        snapshot_payload_sha256: $snap.payload_sha256
        placement_identity: ($plan.payload.placement_plan.identity? | default "")
        handoff_action_count: ($handoff_actions | length)
        handoff_actions: $handoff_actions
        violations: $plan.payload.violations
        apply_errors: $apply_errors
    }
    let receipt_sha256 = (canonical_sha256 $receipt_payload)
    let unsigned_receipt = {
        schema: "kiln.distributed-aspen.realization-receipt.v1"
        run_id: $meta.run_id
        candidate_commit: $meta.candidate_commit
        receipt_sha256: $receipt_sha256
        payload: $receipt_payload
    }
    let receipt_in = ($run_dir | path join "realization-receipt.raw.json")
    let receipt_out = ($run_dir | path join "realization-receipt.json")
    $unsigned_receipt | to json | save --force $receipt_in

    # Seal canonical BLAKE3 receipt_hash with `kiln evidence` when available.
    let kiln_bin = (resolve_kiln_bin $meta.repo_root)
    let blake3_hash = if not ($kiln_bin | is-empty) {
        let ev_res = (^$kiln_bin evidence $receipt_in $receipt_out | complete)
        if $ev_res.exit_code == 0 {
            ($ev_res.stdout | str trim)
        } else {
            $unsigned_receipt | to json | save --force $receipt_out
            ""
        }
    } else {
        $unsigned_receipt | to json | save --force $receipt_out
        ""
    }

    print $"DISTRIBUTED_ASPEN_RUN_DIR=($run_dir)"
    print $"DISTRIBUTED_ASPEN_REALIZATION=($status)"
    print $"DISTRIBUTED_ASPEN_RECEIPT_SHA256=($receipt_sha256)"
    if not ($blake3_hash | is-empty) {
        print $"DISTRIBUTED_ASPEN_RECEIPT_BLAKE3=($blake3_hash)"
    }
}
