//! Unit tests for slot accounting and pressure-aware machine routing.

#[test]
// r[verify kiln.fleet.dispatch]
fn free_slots_and_placement_follow_observed_occupancy_and_checkouts() {
    let inv = super::inventory();
    let counts = |used: u32| {
        kiln_adapter_herdr::MachineLoad::Available(kiln_adapter_herdr::KindCounts::from([(
            kiln_adapter_herdr::AgentKind::Omp,
            used,
        )]))
    };
    let occupancy = kiln_adapter_herdr::Occupancy {
        machines: std::collections::BTreeMap::from([
            ("aspen1".into(), counts(1)),
            ("aspen3".into(), counts(1)),
        ]),
        pressure: std::collections::BTreeMap::new(),
    };
    assert_eq!(
        super::super::free_slots(&inv, &occupancy, &[kiln_adapter_herdr::AgentKind::Omp]),
        4
    );
    assert_eq!(
        super::super::free_slots(&inv, &occupancy, &[kiln_adapter_herdr::AgentKind::Claude]),
        0
    );
    assert_eq!(
        super::super::choose_machine(
            &inv,
            &occupancy,
            &[kiln_adapter_herdr::AgentKind::Omp],
            "onixresearch/KILN"
        ),
        Some("aspen3".to_owned())
    );
    assert_eq!(
        super::super::choose_machine(
            &inv,
            &occupancy,
            &[kiln_adapter_herdr::AgentKind::Omp],
            "other/repo"
        ),
        None
    );
    let full = kiln_adapter_herdr::Occupancy {
        machines: std::collections::BTreeMap::from([("aspen3".into(), counts(2))]),
        pressure: std::collections::BTreeMap::new(),
    };
    assert_eq!(
        super::super::free_slots(&inv, &full, &[kiln_adapter_herdr::AgentKind::Omp]),
        0
    );
    assert_eq!(
        super::super::choose_machine(
            &inv,
            &full,
            &[kiln_adapter_herdr::AgentKind::Omp],
            "OnixResearch/kiln"
        ),
        None
    );
}

#[test]
fn choose_machine_with_policy_routes_around_saturated_host() {
    let mut inv = super::inventory();
    inv.machines = vec![
        super::machine("aspen1", true, 2),
        super::machine("aspen3", true, 2),
    ];
    let counts = |used: u32| {
        kiln_adapter_herdr::MachineLoad::Available(kiln_adapter_herdr::KindCounts::from([(
            kiln_adapter_herdr::AgentKind::Omp,
            used,
        )]))
    };
    let now_ms = 500_000;
    let occupancy = kiln_adapter_herdr::Occupancy {
        machines: std::collections::BTreeMap::from([
            ("aspen1".into(), counts(0)),
            ("aspen3".into(), counts(1)),
        ]),
        pressure: std::collections::BTreeMap::from([
            (
                "aspen1".into(),
                kiln_adapter_herdr::HostPressure {
                    cpu_permille: 980,
                    memory_permille: 500,
                    gpu_permille: None,
                    observed_at_ms: now_ms,
                    compute_offer: None,
                },
            ),
            (
                "aspen3".into(),
                kiln_adapter_herdr::HostPressure {
                    cpu_permille: 200,
                    memory_permille: 300,
                    gpu_permille: Some(150),
                    observed_at_ms: now_ms,
                    compute_offer: None,
                },
            ),
        ]),
    };
    let policy = super::super::helpers::constants::default_pressure_policy();
    // aspen1 has 0 agents but exceeds CPU ceiling -> chooses aspen3 despite 1 active agent.
    assert_eq!(
        super::super::choose_machine_with_policy(&super::super::MachineChoiceInput {
            inventory: &inv,
            occupancy: &occupancy,
            kinds: &[kiln_adapter_herdr::AgentKind::Omp],
            repository: "OnixResearch/kiln",
            now_ms,
            policy: &policy,
        }),
        Some("aspen3".to_owned())
    );
}

#[test]
fn free_slots_with_overrides_applies_live_slot_caps() {
    let inv = super::inventory();
    let counts = |used: u32| {
        kiln_adapter_herdr::MachineLoad::Available(kiln_adapter_herdr::KindCounts::from([(
            kiln_adapter_herdr::AgentKind::Omp,
            used,
        )]))
    };
    let occupancy = kiln_adapter_herdr::Occupancy {
        machines: std::collections::BTreeMap::from([
            ("aspen1".into(), counts(1)),
            ("aspen3".into(), counts(1)),
        ]),
        pressure: std::collections::BTreeMap::new(),
    };
    assert_eq!(
        super::super::free_slots_with_overrides(
            &inv,
            &occupancy,
            &[kiln_adapter_herdr::AgentKind::Omp],
            |_| None,
        ),
        4
    );
    assert_eq!(
        super::super::free_slots_with_overrides(
            &inv,
            &occupancy,
            &[kiln_adapter_herdr::AgentKind::Omp],
            |label| match label {
                "aspen1" => Some(1),
                "aspen3" => Some(6),
                _ => None,
            },
        ),
        5
    );
    assert_eq!(
        super::super::free_slots_with_overrides(
            &inv,
            &occupancy,
            &[kiln_adapter_herdr::AgentKind::Claude],
            |_| Some(8),
        ),
        0
    );
}

fn sample_offer(
    host_id: &str,
    observed_at_ms: u64,
    accelerators: Vec<kiln_adapter_herdr::AcceleratorGresDescriptor>,
    warm_model_digests: std::collections::BTreeSet<String>,
    kv_cache_prefixes: std::collections::BTreeSet<String>,
    peer_links: Vec<kiln_adapter_herdr::InterconnectLink>,
) -> kiln_adapter_herdr::ComputeOfferV1 {
    kiln_adapter_herdr::ComputeOfferV1 {
        schema: kiln_adapter_herdr::COMPUTE_OFFER_V1_SCHEMA.to_owned(),
        host_id: host_id.to_owned(),
        revision: 1,
        topology_generation: 1,
        observed_at_ms,
        accelerators,
        warm_model_digests,
        kv_cache_prefixes,
        peer_links,
    }
}

fn sample_accel(
    device_id: &str,
    kind: kiln_adapter_herdr::AcceleratorKind,
    vram_mib: (u64, u64),
    compute_util_permille: u16,
    unified_memory_pool: bool,
    hotplug: (kiln_adapter_herdr::HotplugState, u64),
) -> kiln_adapter_herdr::AcceleratorGresDescriptor {
    kiln_adapter_herdr::AcceleratorGresDescriptor {
        device_id: device_id.to_owned(),
        kind,
        label: Some(kind.as_str().to_owned()),
        vram_total_mib: vram_mib.0,
        vram_used_mib: vram_mib.1,
        compute_util_permille,
        unified_memory_pool,
        hotplug_state: hotplug.0,
        generation_epoch: hotplug.1,
    }
}

#[test]
fn gres_routing_handles_locality_npu_rdma_spillover_and_hotplug_eviction() -> Result<(), String> {
    let mut inv = super::inventory();
    inv.machines = vec![
        super::machine("aspen1", true, 4),
        super::machine("aspen2", true, 4),
        super::machine("aspen3", true, 4),
        super::machine("britton-desktop", true, 4),
        super::machine("britton-mac-pro", true, 4),
        super::machine("spark-1", false, 4), // no repo checkout, available as RDMA spillover peer
    ];
    let now_ms = 600_000;
    let model_digest = format!("blake3:{}", "b".repeat(64));

    let offer_aspen1 = sample_offer(
        "aspen1",
        now_ms,
        vec![sample_accel(
            "rocm0",
            kiln_adapter_herdr::AcceleratorKind::AmdRocmGpu,
            (98_304, 8_192),
            150,
            true,
            (kiln_adapter_herdr::HotplugState::Attached, 1),
        )],
        std::collections::BTreeSet::from([model_digest.clone()]),
        std::collections::BTreeSet::from(["repo:kiln:v2".to_owned()]),
        vec![kiln_adapter_herdr::InterconnectLink {
            peer_host: "spark-1".to_owned(),
            transport: kiln_adapter_herdr::InterconnectKind::Rdma,
            mtu_bytes: 9_000,
            bandwidth_gbps: 100,
            healthy: true,
        }],
    );
    let offer_aspen2 = sample_offer(
        "aspen2",
        now_ms,
        vec![
            sample_accel(
                "rocm0",
                kiln_adapter_herdr::AcceleratorKind::AmdRocmGpu,
                (49_152, 4_096),
                100,
                true,
                (kiln_adapter_herdr::HotplugState::Attached, 1),
            ),
            sample_accel(
                "xdna0",
                kiln_adapter_herdr::AcceleratorKind::AmdXdnaNpu,
                (8_192, 256),
                50,
                true,
                (kiln_adapter_herdr::HotplugState::Attached, 1),
            ),
        ],
        std::collections::BTreeSet::new(),
        std::collections::BTreeSet::new(),
        vec![],
    );
    let offer_aspen3 = sample_offer(
        "aspen3",
        now_ms,
        vec![
            sample_accel(
                "rocm0",
                kiln_adapter_herdr::AcceleratorKind::AmdRocmGpu,
                (102_400, 8_192),
                100,
                true,
                (kiln_adapter_herdr::HotplugState::Attached, 1),
            ),
            sample_accel(
                "usb4-rtx5080",
                kiln_adapter_herdr::AcceleratorKind::NvidiaCudaGpu,
                (16_384, 1_024),
                100,
                false,
                (kiln_adapter_herdr::HotplugState::Attached, 1),
            ),
        ],
        std::collections::BTreeSet::new(),
        std::collections::BTreeSet::new(),
        vec![],
    );
    let offer_desktop = sample_offer(
        "britton-desktop",
        now_ms,
        vec![
            sample_accel(
                "tt-p150a-0",
                kiln_adapter_herdr::AcceleratorKind::TenstorrentBlackhole,
                (32_768, 0),
                50,
                false,
                (kiln_adapter_herdr::HotplugState::Attached, 1),
            ),
            sample_accel(
                "tt-p150a-1",
                kiln_adapter_herdr::AcceleratorKind::TenstorrentBlackhole,
                (32_768, 0),
                50,
                false,
                (kiln_adapter_herdr::HotplugState::Attached, 1),
            ),
        ],
        std::collections::BTreeSet::new(),
        std::collections::BTreeSet::new(),
        vec![],
    );
    let offer_mac = sample_offer(
        "britton-mac-pro",
        now_ms,
        vec![
            sample_accel(
                "g14d0",
                kiln_adapter_herdr::AcceleratorKind::AppleG14dGpu,
                (63_488, 4_096),
                50,
                true,
                (kiln_adapter_herdr::HotplugState::Attached, 1),
            ),
            sample_accel(
                "amx0",
                kiln_adapter_herdr::AcceleratorKind::AppleAmx,
                (196_608, 16_384),
                50,
                true,
                (kiln_adapter_herdr::HotplugState::Attached, 1),
            ),
        ],
        std::collections::BTreeSet::new(),
        std::collections::BTreeSet::new(),
        vec![],
    );
    let offer_spark = sample_offer(
        "spark-1",
        now_ms,
        vec![sample_accel(
            "gb10-0",
            kiln_adapter_herdr::AcceleratorKind::NvidiaGb10,
            (131_072, 4_096),
            50,
            true,
            (kiln_adapter_herdr::HotplugState::Attached, 1),
        )],
        std::collections::BTreeSet::new(),
        std::collections::BTreeSet::new(),
        vec![],
    );

    let mk_pressure = |cpu: u16, mem: u16, offer: kiln_adapter_herdr::ComputeOfferV1| {
        kiln_adapter_herdr::HostPressure {
            cpu_permille: cpu,
            memory_permille: mem,
            gpu_permille: None,
            observed_at_ms: now_ms,
            compute_offer: None,
        }
        .with_compute_offer(offer)
    };
    let idle = || kiln_adapter_herdr::MachineLoad::Available(kiln_adapter_herdr::KindCounts::new());
    let occupancy = kiln_adapter_herdr::Occupancy {
        machines: std::collections::BTreeMap::from([
            ("aspen1".into(), idle()),
            ("aspen2".into(), idle()),
            ("aspen3".into(), idle()),
            ("britton-desktop".into(), idle()),
            ("britton-mac-pro".into(), idle()),
            ("spark-1".into(), idle()),
        ]),
        pressure: std::collections::BTreeMap::from([
            ("aspen1".into(), mk_pressure(280, 300, offer_aspen1.clone())),
            ("aspen2".into(), mk_pressure(150, 200, offer_aspen2.clone())),
            ("aspen3".into(), mk_pressure(180, 200, offer_aspen3.clone())),
            (
                "britton-desktop".into(),
                mk_pressure(120, 180, offer_desktop.clone()),
            ),
            (
                "britton-mac-pro".into(),
                mk_pressure(120, 180, offer_mac.clone()),
            ),
            ("spark-1".into(), mk_pressure(100, 150, offer_spark.clone())),
        ]),
    };

    let policy = super::super::helpers::constants::default_pressure_policy();
    let fleet_summary = super::super::helpers::constants::gres::summarize_observed_fleet_gres(
        occupancy.pressure.values(),
    );
    assert_eq!(fleet_summary.fleet_max_gpus, 10);

    // 1. Warm Bao CAS weights + KV prefix route to aspen1.
    let warm_req = kiln_adapter_herdr::WorkloadGresRequirement {
        profile: kiln_adapter_herdr::WorkloadProfile::LlmInference,
        preferred_kinds: vec![kiln_adapter_herdr::AcceleratorKind::AmdRocmGpu],
        require_preferred_kind: true,
        min_vram_mib: 65_536,
        prefer_unified_memory: true,
        model_weight_digest: Some(model_digest),
        kv_cache_prefix: Some("repo:kiln:v2".to_owned()),
        allow_multi_node_spillover: false,
    };
    let placed = super::super::helpers::constants::gres::choose_machine_with_gres(
        &super::super::helpers::constants::gres::GresChoiceInput {
            inventory: &inv,
            occupancy: &occupancy,
            kinds: &[kiln_adapter_herdr::AgentKind::Omp],
            repository: "OnixResearch/kiln",
            requirement: &warm_req,
            now_ms,
            policy: &policy,
        },
    )
    .ok_or_else(|| "expected GRES placement on aspen1".to_owned())?;
    assert_eq!(placed.machine, "aspen1");
    assert!(placed.warm_model_hit);
    assert!(placed.kv_cache_hit);

    // 2. Audio/embedding workload selects XDNA 2 NPU on aspen2.
    let npu_req = kiln_adapter_herdr::WorkloadGresRequirement {
        profile: kiln_adapter_herdr::WorkloadProfile::AudioEmbedding,
        min_vram_mib: 2_048,
        ..kiln_adapter_herdr::WorkloadGresRequirement::default()
    };
    let npu_placed = super::super::helpers::constants::gres::choose_machine_with_gres(
        &super::super::helpers::constants::gres::GresChoiceInput {
            inventory: &inv,
            occupancy: &occupancy,
            kinds: &[kiln_adapter_herdr::AgentKind::Omp],
            repository: "OnixResearch/kiln",
            requirement: &npu_req,
            now_ms,
            policy: &policy,
        },
    )
    .ok_or_else(|| "expected NPU placement on aspen2".to_owned())?;
    assert_eq!(npu_placed.machine, "aspen2");
    assert_eq!(
        npu_placed.accelerator_kind,
        Some(kiln_adapter_herdr::AcceleratorKind::AmdXdnaNpu)
    );

    // 3. Multi-node RDMA spillover: aspen1 (repo checkout, ~88 GiB free) + spark-1 (RDMA peer, ~124 GiB free) >= 190 GiB.
    let spill_req = kiln_adapter_herdr::WorkloadGresRequirement {
        profile: kiln_adapter_herdr::WorkloadProfile::LlmTraining,
        min_vram_mib: 194_560,
        allow_multi_node_spillover: true,
        ..kiln_adapter_herdr::WorkloadGresRequirement::default()
    };
    let spill_placed = super::super::helpers::constants::gres::choose_machine_with_gres(
        &super::super::helpers::constants::gres::GresChoiceInput {
            inventory: &inv,
            occupancy: &occupancy,
            kinds: &[kiln_adapter_herdr::AgentKind::Omp],
            repository: "OnixResearch/kiln",
            requirement: &spill_req,
            now_ms,
            policy: &policy,
        },
    )
    .ok_or_else(|| "expected RDMA spillover placement".to_owned())?;
    assert_eq!(spill_placed.machine, "aspen1");
    assert_eq!(spill_placed.spillover_peers, vec!["spark-1".to_owned()]);

    // 4. Hot-plug RTX 5080 disconnect on aspen3 cleanly evicts active lease and re-places on britton-desktop.
    let mut aspen3_detached = offer_aspen3.clone();
    if let Some(egpu) = aspen3_detached
        .accelerators
        .iter_mut()
        .find(|a| a.device_id == "usb4-rtx5080")
    {
        egpu.hotplug_state = kiln_adapter_herdr::HotplugState::Detached;
    }
    let prev_offers = std::collections::BTreeMap::from([
        ("aspen3".to_owned(), offer_aspen3),
        ("britton-desktop".to_owned(), offer_desktop.clone()),
    ]);
    let curr_offers = std::collections::BTreeMap::from([
        ("aspen3".to_owned(), aspen3_detached),
        ("britton-desktop".to_owned(), offer_desktop),
    ]);
    let lease = kiln_adapter_herdr::ActiveAcceleratorLease {
        lease_id: "lease-egpu-rtx5080".to_owned(),
        host_id: "aspen3".to_owned(),
        device_id: "usb4-rtx5080".to_owned(),
        kind: kiln_adapter_herdr::AcceleratorKind::NvidiaCudaGpu,
        generation_epoch: 1,
        requirement: kiln_adapter_herdr::WorkloadGresRequirement {
            profile: kiln_adapter_herdr::WorkloadProfile::LlmInference,
            preferred_kinds: vec![
                kiln_adapter_herdr::AcceleratorKind::NvidiaCudaGpu,
                kiln_adapter_herdr::AcceleratorKind::TenstorrentBlackhole,
            ],
            require_preferred_kind: true,
            min_vram_mib: 12_288,
            ..kiln_adapter_herdr::WorkloadGresRequirement::default()
        },
    };
    let transitions = super::super::helpers::constants::gres::reconcile_hotplug_for_repository(
        &super::super::helpers::constants::gres::HotplugRepoReconcileInput {
            previous_offers: &prev_offers,
            current_offers: &curr_offers,
            active_leases: &[lease],
            inventory: &inv,
            occupancy: &occupancy,
            kinds: &[kiln_adapter_herdr::AgentKind::Omp],
            repository: "OnixResearch/kiln",
            now_ms: now_ms + 1_000,
            policy: &policy,
        },
    );
    let evicted = transitions
        .into_iter()
        .find_map(|t| match t {
            kiln_adapter_herdr::HotplugTransition::EvictLease {
                lease_id,
                reason,
                replacement,
                ..
            } => Some((lease_id, reason, replacement)),
            _ => None,
        })
        .ok_or_else(|| "expected hot-plug eviction".to_owned())?;
    assert_eq!(evicted.0, "lease-egpu-rtx5080");
    assert_eq!(
        evicted.1,
        kiln_adapter_herdr::HotplugEvictionReason::DeviceDetached
    );
    let repl = evicted
        .2
        .ok_or_else(|| "expected replacement on britton-desktop".to_owned())?;
    assert_eq!(repl.machine, "britton-desktop");
    assert_eq!(
        repl.accelerator_kind,
        Some(kiln_adapter_herdr::AcceleratorKind::TenstorrentBlackhole)
    );
    Ok(())
}
