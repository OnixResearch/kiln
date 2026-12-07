# Node 1 of workflows/kiln-distributed-aspen.ncl:
# Compute typed kiln-fleet-core::{autoscaler, placement} scale & placement plan
# across britton-desktop, aspen3, aspen1, and Cloud Hypervisor MicroVMs.
# Enforces bounded caps, FDB limits, hourly budget ceilings, disruption budgets,
# Molten quorum health, and pairwise disjoint placement scopes (fail-closed).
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

def resolve_kiln_fleet_bin [repo_root: string] {
    let explicit = ($env.KILN_FLEET_BIN? | default "" | str trim)
    if (not ($explicit | is-empty)) and ($explicit | path exists) {
        return $explicit
    }
    let env_target = ($env.CARGO_TARGET_DIR? | default "" | str trim)
    let candidates = [
        (if ($env_target | is-empty) { "" } else { $env_target | path join "debug" "kiln-fleet" })
        ($env.HOME | path join ".cargo-target" "debug" "kiln-fleet")
        ($repo_root | path join "target" "debug" "kiln-fleet")
        (which kiln-fleet | get -o 0.path | default "")
    ]
    for candidate in $candidates {
        if (not ($candidate | is-empty)) and ($candidate | path exists) {
            return $candidate
        }
    }
    let build_target = if ($env_target | is-empty) {
        ($env.HOME | path join ".cargo-target")
    } else {
        $env_target
    }
    let res = (with-env {
        CARGO_TARGET_DIR: $build_target
        CARGO_PROFILE_DEV_DEBUG: "0"
        CARGO_INCREMENTAL: "0"
    } {
        ^cargo build --locked --offline -p kiln-fleet --bin kiln-fleet | complete
    })
    let built = ($build_target | path join "debug" "kiln-fleet")
    if ($res.exit_code != 0) or (not ($built | path exists)) {
        error make { msg: $"fail-closed: unable to locate or build kiln-fleet binary: ($res.stderr | str trim)" }
    }
    $built
}

def main [] {
    let stdin_text = ($in | default "")
    let ctx = (resolve_ctx $stdin_text)
    let run_dir = $ctx.run_dir
    let meta = $ctx.meta
    cd $meta.repo_root

    let snap_path = ($run_dir | path join "snapshot.json")
    if not ($snap_path | path exists) {
        error make { msg: $"fail-closed: missing snapshot.json in ($run_dir)" }
    }
    let snap = (open $snap_path)
    if ($snap.run_id != $meta.run_id) or ($snap.candidate_commit != $meta.candidate_commit) {
        error make { msg: "fail-closed: snapshot identity mismatch" }
    }
    let recomputed_snap_sha = (canonical_sha256 $snap.payload)
    if $recomputed_snap_sha != $snap.payload_sha256 {
        error make { msg: "fail-closed: snapshot payload_sha256 mismatch" }
    }

    let kiln_fleet = (resolve_kiln_fleet_bin $meta.repo_root)
    let payload = $snap.payload
    let now_ms = ($payload.now_ms? | default $meta.started_epoch_ms)
    let cluster_budget = ($payload.cluster_max_hourly_budget_cents? | default 0)

    mut violations = []
    mut scale_decisions = []
    mut total_estimated_hourly_cents = 0

    # Verify Molten coordination quorum health and voter set.
    let coord = ($payload.molten_coordination? | default {})
    let voters = ($coord.voters? | default [])
    if not ($coord.quorum_healthy? | default false) {
        $violations = ($violations | append "molten_quorum_unhealthy: molten-coordination-core quorum is degraded")
    }
    for required_host in ["britton-desktop", "aspen3", "aspen1"] {
        if not ($required_host in $voters) {
            $violations = ($violations | append $"molten_quorum_missing_voter: ($required_host)")
        }
    }
    if ($coord.fence_epoch? | default 0) <= 0 {
        $violations = ($violations | append "molten_fence_invalid: fence_epoch must be positive")
    }

    let hosts = ($payload.hosts? | default [])
    let seen_hosts = ($hosts | get -o host | default [])
    for required_host in ["britton-desktop", "aspen3", "aspen1"] {
        if not ($required_host in $seen_hosts) {
            $violations = ($violations | append $"inventory_missing_host: ($required_host)")
        }
    }

    let server = ($env.KILN_FLEET_SERVER? | default "" | str trim)
    for host in $hosts {
        let host_name = ($host.host? | default "")
        mut args = ["scale-plan"]
        if $meta.mode == "live" {
            $args = ($args | append ["--server", $server])
        } else {
            $args = ($args | append ["--local", "--now-ms", $"($now_ms)"])
        }
        $args = ($args | append [
            "--pool", $"($host.pool_id)"
            "--provider", $"($host.provider)"
            "--min", $"($host.min_workers)"
            "--max", $"($host.max_workers)"
            "--queue", $"($host.queue_depth)"
            "--active", $"($host.active_workers)"
            "--idle", $"($host.idle_workers)"
            "--draining", $"($host.draining_workers? | default 0)"
            "--pressure", $"($host.pressure_permille? | default 0)"
            "--target-queue", $"($host.target_queue_per_worker? | default 1)"
            "--max-step", $"($host.max_scale_step? | default 4)"
            "--up-cooldown-ms", $"($host.scale_up_cooldown_ms? | default 60000)"
            "--down-cooldown-ms", $"($host.scale_down_cooldown_ms? | default 300000)"
            "--unit-cost-cents", $"($host.unit_cost_cents_per_hour? | default 0)"
            "--budget-cents", $"($host.max_hourly_budget_cents? | default 0)"
        ])
        let last_scale = ($host.last_scale_ms? | default null)
        if $last_scale != null {
            $args = ($args | append ["--last-scale-ms", $"($last_scale)"])
        }

        let res = (^$kiln_fleet ...$args | complete)
        if $res.exit_code != 0 {
            let err_msg = ($res.stderr | str trim)
            $violations = ($violations | append $"autoscaler_rejected: host=($host_name) ($err_msg)")
            $scale_decisions = ($scale_decisions | append {
                host: $host_name
                pool_id: $host.pool_id
                status: "REJECTED"
                action: "error"
                error: $err_msg
                estimated_hourly_cents: 0
            })
        } else {
            let parsed = ($res.stdout | from json)
            let dec = $parsed.decision
            let action = ($dec.action? | default "unknown")
            let unit_cost = ($host.unit_cost_cents_per_hour? | default 0)
            let est_cents = match $action {
                "scale_up" => ($dec.estimated_hourly_cents? | default 0)
                "scale_down" => ($dec.estimated_hourly_cents? | default 0)
                "hold" => (($dec.current_workers? | default 0) * $unit_cost)
                "budget_capped" => (($dec.current_workers? | default 0) * $unit_cost)
                "cooldown_active" => ((($host.active_workers? | default 0) + ($host.idle_workers? | default 0)) * $unit_cost)
                _ => 0
            }
            $total_estimated_hourly_cents = ($total_estimated_hourly_cents + $est_cents)

            mut host_ok = true
            if $action == "budget_capped" {
                $host_ok = false
                $violations = ($violations | append $"over_budget: host=($host_name) ($dec.reason? | default 'budget capped')")
            }
            if $action == "scale_up" {
                let target = ($dec.target_workers? | default 0)
                let fdb_limit = ($host.fdb_microvm_limit? | default 0)
                if $target > $fdb_limit {
                    $host_ok = false
                    $violations = ($violations | append $"fdb_limit_exceeded: host=($host_name) target=($target) > fdb_microvm_limit=($fdb_limit)")
                }
            }
            if ($action in ["scale_up", "scale_down"]) {
                let is_paused = ($host.paused? | default false)
                let is_draining = ($host.draining? | default false)
                let avail_disruption = ($host.disruption_budget_available? | default 0)
                if $is_paused or $is_draining or ($avail_disruption <= 0) {
                    $host_ok = false
                    $violations = ($violations | append $"disruption_blocked: host=($host_name) paused=($is_paused) draining=($is_draining) budget=($avail_disruption)")
                }
            }

            $scale_decisions = ($scale_decisions | append {
                host: $host_name
                pool_id: $host.pool_id
                status: (if $host_ok { "ADMITTED" } else { "REJECTED" })
                action: $action
                decision: $dec
                estimated_hourly_cents: $est_cents
            })
        }
    }

    if ($cluster_budget > 0) and ($total_estimated_hourly_cents > $cluster_budget) {
        $violations = ($violations | append $"cluster_over_budget: total_estimated_hourly_cents=($total_estimated_hourly_cents) > cluster_max_hourly_budget_cents=($cluster_budget)")
    }

    # Validate multi-host placement plan via real kiln-fleet-core::placement!
    let pending_units = ($payload.pending_placement_units? | default [])
    let placement_plan = if ($pending_units | is-empty) {
        {
            schema: "kiln.fleet-placement-local.v1"
            status: "SKIPPED_EMPTY"
            identity: ""
            destinations: []
            unit_count: 0
            units: []
        }
    } else {
        let req_path = ($run_dir | path join "placement-request.json")
        { units: $pending_units } | to json | save --force $req_path
        let p_res = (^$kiln_fleet placement-plan --local --input $req_path | complete)
        if $p_res.exit_code != 0 {
            let err_msg = ($p_res.stderr | str trim)
            $violations = ($violations | append $"placement_rejected: ($err_msg)")
            {
                schema: "kiln.fleet-placement-local.v1"
                status: "REJECTED"
                identity: ""
                destinations: []
                unit_count: ($pending_units | length)
                units: []
                error: $err_msg
            }
        } else {
            let p_doc = ($p_res.stdout | from json)
            for dest in ($p_doc.destinations? | default []) {
                let host_rec = ($hosts | where {|h| $h.host == $dest } | get -o 0)
                if $host_rec == null {
                    $violations = ($violations | append $"placement_unknown_destination: ($dest)")
                } else if ($host_rec.paused? | default false) or ($host_rec.draining? | default false) {
                    $violations = ($violations | append $"placement_destination_unavailable: ($dest)")
                }
            }
            {
                schema: $p_doc.schema
                status: "ADMITTED"
                identity: $p_doc.identity
                destinations: $p_doc.destinations
                unit_count: $p_doc.unit_count
                units: $p_doc.units
            }
        }
    }

    let plan_status = if ($violations | is-empty) { "ADMITTED" } else { "REJECTED" }
    let plan_payload = {
        mode: $meta.mode
        scenario: $meta.scenario
        status: $plan_status
        planner_binary: $kiln_fleet
        molten_coordination: $coord
        total_estimated_hourly_cents: $total_estimated_hourly_cents
        cluster_max_hourly_budget_cents: $cluster_budget
        scale_decisions: $scale_decisions
        placement_plan: $placement_plan
        violations: $violations
    }
    let plan_sha256 = (canonical_sha256 $plan_payload)
    let plan_doc = {
        schema: "kiln.distributed-aspen.plan.v1"
        run_id: $meta.run_id
        candidate_commit: $meta.candidate_commit
        snapshot_payload_sha256: $snap.payload_sha256
        plan_sha256: $plan_sha256
        payload: $plan_payload
    }
    $plan_doc | to json | save --force ($run_dir | path join "plan.json")

    print $"DISTRIBUTED_ASPEN_RUN_DIR=($run_dir)"
    print $"DISTRIBUTED_ASPEN_PLAN_STATUS=($plan_status)"
    print $"DISTRIBUTED_ASPEN_PLAN_SHA256=($plan_sha256)"
    print $"DISTRIBUTED_ASPEN_VIOLATION_COUNT=($violations | length)"
}
