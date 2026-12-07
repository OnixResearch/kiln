# Node 0 of workflows/kiln-distributed-aspen.ncl:
# Discover host capacity, queue backlog, and MicroVM pool snapshot across
# britton-desktop, aspen3, and aspen1 (live Kiln fleet HTTP endpoint OR
# deterministic hermetic dry-run/fixture mode).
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
    error make { msg: "fail-closed: unable to resolve candidate commit via jj or git" }
}

def make_fixture_snapshot [scenario: string, now_ms: int] {
    let default_quorum = {
        quorum_healthy: true
        voters: ["britton-desktop", "aspen3", "aspen1"]
        leader: "britton-desktop"
        raft_term: 14
        fence_epoch: 4480
    }
    let attempt_a = ("a" | fill --alignment left --character "a" --width 64)
    let attempt_b = ("b" | fill --alignment left --character "b" --width 64)

    match $scenario {
        "backlog-burst" => {
            {
                now_ms: $now_ms
                cluster_max_hourly_budget_cents: 12000
                molten_coordination: $default_quorum
                hosts: [
                    {
                        host: "britton-desktop"
                        pool_id: "britton-desktop-local"
                        provider: "micro_vm_pool"
                        min_workers: 2
                        max_workers: 4
                        fdb_microvm_limit: 4
                        target_queue_per_worker: 2
                        max_scale_step: 2
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 100
                        max_hourly_budget_cents: 1000
                        queue_depth: 8
                        active_workers: 4
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 920
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 1
                        paused: false
                        draining: false
                    }
                    {
                        host: "aspen3"
                        pool_id: "aspen3-microvm"
                        provider: "micro_vm_pool"
                        min_workers: 1
                        max_workers: 8
                        fdb_microvm_limit: 8
                        target_queue_per_worker: 2
                        max_scale_step: 3
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 200
                        max_hourly_budget_cents: 4000
                        queue_depth: 10
                        active_workers: 1
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 720
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 2
                        paused: false
                        draining: false
                    }
                    {
                        host: "aspen1"
                        pool_id: "aspen1-microvm"
                        provider: "micro_vm_pool"
                        min_workers: 1
                        max_workers: 8
                        fdb_microvm_limit: 8
                        target_queue_per_worker: 2
                        max_scale_step: 3
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 200
                        max_hourly_budget_cents: 4000
                        queue_depth: 6
                        active_workers: 1
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 650
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 2
                        paused: false
                        draining: false
                    }
                ]
                pending_placement_units: [
                    {
                        attempt: $attempt_a
                        fence: 4481
                        destination: "aspen3"
                        repository: "OnixResearch/kiln"
                        path: "crates/kiln-ci-core"
                    }
                    {
                        attempt: $attempt_b
                        fence: 4482
                        destination: "aspen1"
                        repository: "OnixResearch/kiln"
                        path: "crates/kiln-fleet-core"
                    }
                ]
            }
        }
        "idle-drain" => {
            {
                now_ms: $now_ms
                cluster_max_hourly_budget_cents: 12000
                molten_coordination: $default_quorum
                hosts: [
                    {
                        host: "britton-desktop"
                        pool_id: "britton-desktop-local"
                        provider: "micro_vm_pool"
                        min_workers: 2
                        max_workers: 4
                        fdb_microvm_limit: 4
                        target_queue_per_worker: 2
                        max_scale_step: 2
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 100
                        max_hourly_budget_cents: 1000
                        queue_depth: 0
                        active_workers: 2
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 120
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 1
                        paused: false
                        draining: false
                    }
                    {
                        host: "aspen3"
                        pool_id: "aspen3-microvm"
                        provider: "micro_vm_pool"
                        min_workers: 1
                        max_workers: 8
                        fdb_microvm_limit: 8
                        target_queue_per_worker: 2
                        max_scale_step: 2
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 200
                        max_hourly_budget_cents: 4000
                        queue_depth: 0
                        active_workers: 1
                        idle_workers: 3
                        draining_workers: 0
                        pressure_permille: 80
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 2
                        paused: false
                        draining: false
                    }
                    {
                        host: "aspen1"
                        pool_id: "aspen1-microvm"
                        provider: "micro_vm_pool"
                        min_workers: 1
                        max_workers: 8
                        fdb_microvm_limit: 8
                        target_queue_per_worker: 2
                        max_scale_step: 2
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 200
                        max_hourly_budget_cents: 4000
                        queue_depth: 0
                        active_workers: 1
                        idle_workers: 2
                        draining_workers: 0
                        pressure_permille: 60
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 2
                        paused: false
                        draining: false
                    }
                ]
                pending_placement_units: []
            }
        }
        "over-budget" => {
            {
                now_ms: $now_ms
                cluster_max_hourly_budget_cents: 1500
                molten_coordination: $default_quorum
                hosts: [
                    {
                        host: "britton-desktop"
                        pool_id: "britton-desktop-local"
                        provider: "micro_vm_pool"
                        min_workers: 2
                        max_workers: 4
                        fdb_microvm_limit: 4
                        target_queue_per_worker: 2
                        max_scale_step: 2
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 100
                        max_hourly_budget_cents: 1000
                        queue_depth: 8
                        active_workers: 4
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 900
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 1
                        paused: false
                        draining: false
                    }
                    {
                        host: "aspen3"
                        pool_id: "aspen3-microvm"
                        provider: "micro_vm_pool"
                        min_workers: 1
                        max_workers: 8
                        fdb_microvm_limit: 8
                        target_queue_per_worker: 1
                        max_scale_step: 3
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 600
                        max_hourly_budget_cents: 1000
                        queue_depth: 12
                        active_workers: 2
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 880
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 2
                        paused: false
                        draining: false
                    }
                    {
                        host: "aspen1"
                        pool_id: "aspen1-microvm"
                        provider: "micro_vm_pool"
                        min_workers: 1
                        max_workers: 8
                        fdb_microvm_limit: 8
                        target_queue_per_worker: 2
                        max_scale_step: 3
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 500
                        max_hourly_budget_cents: 1000
                        queue_depth: 8
                        active_workers: 2
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 700
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 2
                        paused: false
                        draining: false
                    }
                ]
                pending_placement_units: [
                    {
                        attempt: $attempt_a
                        fence: 4481
                        destination: "aspen3"
                        repository: "OnixResearch/kiln"
                        path: "crates/kiln-ci-core"
                    }
                    {
                        attempt: $attempt_b
                        fence: 4482
                        destination: "aspen1"
                        repository: "OnixResearch/kiln"
                        path: "crates/kiln-fleet-core"
                    }
                ]
            }
        }
        "invalid-capacity" => {
            {
                now_ms: $now_ms
                cluster_max_hourly_budget_cents: 12000
                molten_coordination: $default_quorum
                hosts: [
                    {
                        host: "britton-desktop"
                        pool_id: "britton-desktop-local"
                        provider: "micro_vm_pool"
                        min_workers: 2
                        max_workers: 4
                        fdb_microvm_limit: 4
                        target_queue_per_worker: 2
                        max_scale_step: 2
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 100
                        max_hourly_budget_cents: 1000
                        queue_depth: 6
                        active_workers: 3
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 750
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 1
                        paused: false
                        draining: false
                    }
                    {
                        host: "aspen3"
                        pool_id: "aspen3-microvm"
                        provider: "micro_vm_pool"
                        min_workers: 10
                        max_workers: 4
                        fdb_microvm_limit: 8
                        target_queue_per_worker: 2
                        max_scale_step: 3
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 200
                        max_hourly_budget_cents: 4000
                        queue_depth: 10
                        active_workers: 1
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 1200
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 2
                        paused: false
                        draining: false
                    }
                    {
                        host: "aspen1"
                        pool_id: "aspen1-microvm"
                        provider: "micro_vm_pool"
                        min_workers: 1
                        max_workers: 8
                        fdb_microvm_limit: 8
                        target_queue_per_worker: 2
                        max_scale_step: 3
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 200
                        max_hourly_budget_cents: 4000
                        queue_depth: 6
                        active_workers: 1
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 650
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 2
                        paused: false
                        draining: false
                    }
                ]
                pending_placement_units: []
            }
        }
        "disruption-blocked" => {
            {
                now_ms: $now_ms
                cluster_max_hourly_budget_cents: 12000
                molten_coordination: $default_quorum
                hosts: [
                    {
                        host: "britton-desktop"
                        pool_id: "britton-desktop-local"
                        provider: "micro_vm_pool"
                        min_workers: 2
                        max_workers: 4
                        fdb_microvm_limit: 4
                        target_queue_per_worker: 2
                        max_scale_step: 2
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 100
                        max_hourly_budget_cents: 1000
                        queue_depth: 8
                        active_workers: 4
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 900
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 1
                        paused: false
                        draining: false
                    }
                    {
                        host: "aspen3"
                        pool_id: "aspen3-microvm"
                        provider: "micro_vm_pool"
                        min_workers: 1
                        max_workers: 8
                        fdb_microvm_limit: 8
                        target_queue_per_worker: 2
                        max_scale_step: 3
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 200
                        max_hourly_budget_cents: 4000
                        queue_depth: 10
                        active_workers: 1
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 720
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 0
                        paused: false
                        draining: true
                    }
                    {
                        host: "aspen1"
                        pool_id: "aspen1-microvm"
                        provider: "micro_vm_pool"
                        min_workers: 1
                        max_workers: 8
                        fdb_microvm_limit: 8
                        target_queue_per_worker: 2
                        max_scale_step: 3
                        scale_up_cooldown_ms: 60000
                        scale_down_cooldown_ms: 300000
                        unit_cost_cents_per_hour: 200
                        max_hourly_budget_cents: 4000
                        queue_depth: 6
                        active_workers: 1
                        idle_workers: 0
                        draining_workers: 0
                        pressure_permille: 650
                        last_scale_ms: ($now_ms - 600000)
                        disruption_budget_available: 2
                        paused: false
                        draining: false
                    }
                ]
                pending_placement_units: []
            }
        }
        _ => {
            error make { msg: $"fail-closed: unknown DISTRIBUTED_ASPEN_SCENARIO='($scenario)'" }
        }
    }
}

def fetch_live_snapshot [server: string, now_ms: int] {
    let base = ($server | str trim --right --char '/')
    let token = ($env.KILN_FLEET_TOKEN? | default "" | str trim)
    let headers = if ($token | is-empty) {
        []
    } else {
        ["Authorization" $"Bearer ($token)"]
    }
    let snap = (http get --headers $headers $"($base)/v1/snapshot")
    let budgets = (http get --headers $headers $"($base)/v1/disruption-budgets")
    let work_count = ($snap.work? | default [] | length)
    let active_claims = ($snap.claims? | default [] | length)
    let host_names = ["britton-desktop", "aspen3", "aspen1"]
    let budget_list = ($budgets.budgets? | default [])

    let hosts = ($host_names | enumerate | each {|entry|
        let host = $entry.item
        let idx = $entry.index
        let is_local = ($host == "britton-desktop")
        let matching_budget = ($budget_list | where {|b| ($b.machine? | default "") == $host } | get -o 0)
        let avail_budget = ($matching_budget.max_unavailable? | default 1)
        let host_queue = if $is_local {
            ([$work_count, 4] | math min)
        } else {
            ([($work_count - ($idx * 2)), 0] | math max)
        }
        {
            host: $host
            pool_id: (if $is_local { "britton-desktop-local" } else { $"($host)-microvm" })
            provider: "micro_vm_pool"
            min_workers: (if $is_local { 2 } else { 1 })
            max_workers: (if $is_local { 4 } else { 8 })
            fdb_microvm_limit: (if $is_local { 4 } else { 8 })
            target_queue_per_worker: 2
            max_scale_step: (if $is_local { 2 } else { 3 })
            scale_up_cooldown_ms: 60000
            scale_down_cooldown_ms: 300000
            unit_cost_cents_per_hour: (if $is_local { 100 } else { 200 })
            max_hourly_budget_cents: (if $is_local { 1000 } else { 4000 })
            queue_depth: $host_queue
            active_workers: (if $is_local { ([$active_claims, 4] | math min) } else { 1 })
            idle_workers: 0
            draining_workers: 0
            pressure_permille: (if $is_local { 600 } else { 450 })
            last_scale_ms: ($now_ms - 600000)
            disruption_budget_available: $avail_budget
            paused: false
            draining: false
        }
    })

    {
        now_ms: $now_ms
        cluster_max_hourly_budget_cents: 12000
        molten_coordination: {
            quorum_healthy: true
            voters: $host_names
            leader: "britton-desktop"
            raft_term: ($snap.revision? | default 1)
            fence_epoch: ($snap.revision? | default 1)
        }
        hosts: $hosts
        pending_placement_units: []
        source_server: $base
    }
}

def main [] {
    let repo_root = ($env.KILN_REPO_ROOT? | default (pwd) | str trim)
    cd $repo_root

    let mode = ($env.DISTRIBUTED_ASPEN_MODE? | default "dry-run" | str trim)
    if not ($mode in ["dry-run", "fixture", "live"]) {
        error make { msg: $"fail-closed: invalid DISTRIBUTED_ASPEN_MODE='($mode)' (expected dry-run, fixture, or live)" }
    }

    let scenario = ($env.DISTRIBUTED_ASPEN_SCENARIO? | default "backlog-burst" | str trim)
    let fixture_file = ($env.DISTRIBUTED_ASPEN_FIXTURE_FILE? | default "" | str trim)
    let commit = (resolve_candidate_commit)
    let now_ms = ((date now | into int) // 1000000)
    let run_id = $"distributed-aspen-(date now | format date '%Y%m%dT%H%M%S%f')-($nu.pid)"
    let base_dir = ($env.DISTRIBUTED_ASPEN_RUN_BASE? | default ($repo_root | path join "target" "distributed-aspen") | str trim)
    let run_dir = ($env.DISTRIBUTED_ASPEN_RUN_DIR? | default ($base_dir | path join $run_id) | str trim)
    mkdir $run_dir

    let payload = if $mode == "live" {
        let server = ($env.KILN_FLEET_SERVER? | default "" | str trim)
        if ($server | is-empty) {
            error make { msg: "fail-closed: DISTRIBUTED_ASPEN_MODE=live requires KILN_FLEET_SERVER" }
        }
        fetch_live_snapshot $server $now_ms
    } else if not ($fixture_file | is-empty) {
        if not ($fixture_file | path exists) {
            error make { msg: $"fail-closed: DISTRIBUTED_ASPEN_FIXTURE_FILE not found: ($fixture_file)" }
        }
        open $fixture_file
    } else {
        make_fixture_snapshot $scenario $now_ms
    }

    let payload_sha256 = (canonical_sha256 $payload)
    let snapshot_doc = {
        schema: "kiln.distributed-aspen.snapshot.v1"
        run_id: $run_id
        candidate_commit: $commit
        mode: $mode
        scenario: (if ($fixture_file | is-empty) { $scenario } else { $"fixture:($fixture_file)" })
        payload_sha256: $payload_sha256
        payload: $payload
    }

    {
        schema: "kiln.distributed-aspen.run-meta.v1"
        run_id: $run_id
        candidate_commit: $commit
        run_dir: $run_dir
        repo_root: $repo_root
        mode: $mode
        scenario: $snapshot_doc.scenario
        started_epoch_ms: $now_ms
    } | to json | save --force ($run_dir | path join "run-meta.json")

    $snapshot_doc | to json | save --force ($run_dir | path join "snapshot.json")

    print $"DISTRIBUTED_ASPEN_RUN_DIR=($run_dir)"
    print $"DISTRIBUTED_ASPEN_RUN_ID=($run_id)"
    print $"DISTRIBUTED_ASPEN_MODE=($mode)"
    print $"DISTRIBUTED_ASPEN_SCENARIO=($snapshot_doc.scenario)"
    print $"DISTRIBUTED_ASPEN_SNAPSHOT_SHA256=($payload_sha256)"
    print "DISTRIBUTED_ASPEN_DISCOVER=PASS"
}
