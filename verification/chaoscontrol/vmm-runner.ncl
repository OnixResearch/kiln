# Canonical deterministic x86_64 KVM VMM guest image, runner configuration, and
# full-stack scenario manifest pairing real kiln-fleet + SQLite WAL +
# onix-deploy + microVM worker shells with kiln-sim safety invariants.
# r[impl kiln.eco.assurance.chaoscontrol]
# r[impl kiln.eco.assurance.chaoscontrol.crash]
# r[impl kiln.eco.assurance.chaoscontrol.replay]
let Contract = import "vmm-contract.ncl" in
{
  schema = "kiln.chaoscontrol-vmm-runner.v1",
  architecture = "x86_64",
  vmm = {
    engine = "chaoscontrol-kvm",
    kvm_device = "/dev/kvm",
    vcpus = 1,
    memory_mib = 1024,
    deterministic_tsc = true,
    snapshot_restore_enabled = true,
    virtual_clock_source = "chaoscontrol-vclock",
  },
  guest = {
    init_binary = "/bin/kiln-chaos-guest",
    pid1_mode = true,
    kernel_cmdline = [
      "console=ttyS0",
      "panic=-1",
      "nokaslr",
      "noapic",
      "nosmp",
      "init=/bin/kiln-chaos-guest",
    ],
    required_binaries = [
      "kiln-chaos-guest",
      "kiln-fleet",
      "kiln-implementer",
      "onix-deploy",
      "kiln-microvm-guest",
    ],
    storage = {
      journal_mode = "WAL",
      synchronous = "FULL",
      atomic_publish = true,
    },
    preflight_flag = "--kvm-preflight",
    negative_fault_flag = "--negative-fault-check",
    campaign_flag = "--campaign",
  },
  replay = {
    evidence_schema = "kiln.chaoscontrol-evidence.v1",
    seed_schedule_tuple_required = true,
    base_seed = 4938271654321,
    min_seeds = 16,
    steps_per_seed = 80,
  },
  scenarios = [
    {
      id = "wal-power-loss-mid-deploy",
      description = "Abrupt power-loss during SQLite WAL checkpoint, controls.json atomic publish, and mid-rollout onix-deploy switch with post-recovery reopen.",
      fault_schedule = "crash_power_loss",
      target_shells = [
        "kiln-fleet",
        "sqlite-wal",
        "onix-deploy",
      ],
      kiln_sim_invariants = [
        "claim_exclusivity",
        "monotonic_fence_and_rv",
        "fdb_quorum_budget",
        "finalizer_terminal_safety",
        "deterministic_replay",
      ],
      seed = 12648430,
      steps = 96,
      inject_disk_errors = true,
      inject_clock_jump_ms = 0,
      inject_partition_drop_pct = 0,
      post_recovery_reopen_sqlite = true,
    },
    {
      id = "multi-host-clock-skew-leases",
      description = "Virtual clock skew across multi-host kiln-fleet claim leases, stale_status_after_ms drift detection, and microVM worker heartbeats.",
      fault_schedule = "clock_skew",
      target_shells = [
        "kiln-fleet",
        "sqlite-wal",
        "microvm-worker",
      ],
      kiln_sim_invariants = [
        "claim_exclusivity",
        "monotonic_fence_and_rv",
        "fdb_quorum_budget",
        "finalizer_terminal_safety",
        "deterministic_replay",
      ],
      seed = 23097379,
      steps = 96,
      inject_disk_errors = false,
      inject_clock_jump_ms = 180000,
      inject_partition_drop_pct = 0,
      post_recovery_reopen_sqlite = true,
    },
    {
      id = "fleet-worker-network-partition-heal",
      description = "Network partition and packet drop between kiln-fleet daemon, onix-deploy probe reporting, and microVM worker lifecycle followed by heal and finalizer drain.",
      fault_schedule = "network_partition",
      target_shells = [
        "kiln-fleet",
        "onix-deploy",
        "microvm-worker",
      ],
      kiln_sim_invariants = [
        "claim_exclusivity",
        "monotonic_fence_and_rv",
        "fdb_quorum_budget",
        "finalizer_terminal_safety",
        "deterministic_replay",
      ],
      seed = 34056915,
      steps = 96,
      inject_disk_errors = false,
      inject_clock_jump_ms = 30000,
      inject_partition_drop_pct = 50,
      post_recovery_reopen_sqlite = true,
    },
  ],
} | Contract.KvmGuestRunnerConfig
