# Typed Nickel contract for Kiln's deterministic x86_64 KVM VMM ChaosControl
# guest image, runner configuration, and full-stack scenario manifest.
# r[impl kiln.eco.assurance.chaoscontrol]
# r[impl kiln.eco.assurance.chaoscontrol.replay]
let Exact = fun expected => std.contract.from_predicate (fun value => value == expected) in
let Integer = fun low high => std.contract.from_predicate (fun x =>
  std.is_number x && x >= low && x <= high && std.number.floor x == x) in
let NonEmptyString = std.contract.from_predicate (fun s =>
  std.is_string s && std.string.length s > 0) in
let NonEmptyArray = std.contract.from_predicate (fun xs =>
  std.is_array xs && std.array.length xs >= 1) in
let HasAll = fun required => std.contract.from_predicate (fun xs =>
  std.is_array xs
  && std.array.all (fun req => std.array.any (fun item => item == req) xs) required) in
let FaultKind = std.contract.from_predicate (fun v =>
  v == "crash_power_loss" || v == "clock_skew" || v == "network_partition") in
let ShellTarget = std.contract.from_predicate (fun v =>
  v == "kiln-fleet"
  || v == "sqlite-wal"
  || v == "onix-deploy"
  || v == "microvm-worker") in
let SimInvariant = std.contract.from_predicate (fun v =>
  v == "claim_exclusivity"
  || v == "monotonic_fence_and_rv"
  || v == "fdb_quorum_budget"
  || v == "finalizer_terminal_safety"
  || v == "deterministic_replay") in
let RequiredShells = [
  "kiln-fleet",
  "sqlite-wal",
  "onix-deploy",
  "microvm-worker",
] in
let RequiredFaultKinds = [
  "crash_power_loss",
  "clock_skew",
  "network_partition",
] in
let RequiredInvariants = [
  "claim_exclusivity",
  "monotonic_fence_and_rv",
  "fdb_quorum_budget",
  "finalizer_terminal_safety",
  "deterministic_replay",
] in
let CoversAllScenarios = std.contract.from_predicate (fun scenarios =>
  let fault_kinds = std.array.map (fun s => s.fault_schedule) scenarios in
  let shells = std.array.flatten (std.array.map (fun s => s.target_shells) scenarios) in
  let invariants = std.array.flatten (std.array.map (fun s => s.kiln_sim_invariants) scenarios) in
  std.array.all (fun f => std.array.any (fun x => x == f) fault_kinds) RequiredFaultKinds
  && std.array.all (fun sh => std.array.any (fun x => x == sh) shells) RequiredShells
  && std.array.all (fun inv => std.array.any (fun x => x == inv) invariants) RequiredInvariants
) in
let Scenario = {
  id | NonEmptyString,
  description | NonEmptyString,
  fault_schedule | FaultKind,
  target_shells | Array ShellTarget | NonEmptyArray,
  kiln_sim_invariants | Array SimInvariant | NonEmptyArray,
  seed | Integer 1 9007199254740991,
  steps | Integer 16 2000,
  inject_disk_errors | Bool,
  inject_clock_jump_ms | Integer 0 600000,
  inject_partition_drop_pct | Integer 0 100,
  post_recovery_reopen_sqlite | Bool,
} in
{
  KvmGuestRunnerConfig = {
    schema | Exact "kiln.chaoscontrol-vmm-runner.v1",
    architecture | Exact "x86_64",
    vmm | {
      engine | Exact "chaoscontrol-kvm",
      kvm_device | Exact "/dev/kvm",
      vcpus | Exact 1,
      memory_mib | Integer 256 4096,
      deterministic_tsc | Exact true,
      snapshot_restore_enabled | Exact true,
      virtual_clock_source | Exact "chaoscontrol-vclock",
    },
    guest | {
      init_binary | Exact "/bin/kiln-chaos-guest",
      pid1_mode | Exact true,
      kernel_cmdline | Array NonEmptyString | NonEmptyArray,
      required_binaries | Array NonEmptyString | HasAll [
        "kiln-chaos-guest",
        "kiln-fleet",
        "kiln-implementer",
        "onix-deploy",
        "kiln-microvm-guest",
      ],
      storage | {
        journal_mode | Exact "WAL",
        synchronous | Exact "FULL",
        atomic_publish | Exact true,
      },
      preflight_flag | Exact "--kvm-preflight",
      negative_fault_flag | Exact "--negative-fault-check",
      campaign_flag | Exact "--campaign",
    },
    replay | {
      evidence_schema | Exact "kiln.chaoscontrol-evidence.v1",
      seed_schedule_tuple_required | Exact true,
      base_seed | Integer 1 9007199254740991,
      min_seeds | Integer 8 256,
      steps_per_seed | Integer 32 2000,
    },
    scenarios | Array Scenario | NonEmptyArray | CoversAllScenarios,
  },
}
