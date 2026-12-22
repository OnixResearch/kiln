use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::*;
use crate::inventory::{AgentSlots, HerdrEnvironment, HerdrMachine, INVENTORY_SCHEMA};

fn digest(ch: char) -> String {
    format!("blake3:{}", std::iter::repeat_n(ch, 64).collect::<String>())
}

fn machine(label: &str, slots: u32) -> HerdrMachine {
    HerdrMachine {
        label: label.to_owned(),
        herdr_machine: Some(label.to_owned()),
        ssh_target: Some(format!("brittonr@{label}")),
        worktree_root: "/home/kiln/worktrees".to_owned(),
        repositories: BTreeMap::from([(
            "OnixResearch/kiln".to_owned(),
            "/srv/repos/kiln".to_owned(),
        )]),
        agents: vec![AgentSlots {
            kind: AgentKind::Omp,
            slots,
            args: Vec::new(),
        }],
    }
}

fn inventory(machines: Vec<HerdrMachine>) -> HerdrInventory {
    HerdrInventory {
        schema: INVENTORY_SCHEMA.to_owned(),
        executable: PathBuf::from("/bin/herdr"),
        backend: None,
        session: "kiln".to_owned(),
        environment: HerdrEnvironment {
            home: "/home/kiln".to_owned(),
            path: "/bin".to_owned(),
            xdg_runtime_dir: None,
            xdg_config_home: None,
            ssh_auth_sock: None,
        },
        timeout_ms: 1_000,
        start_timeout_ms: 1_000,
        max_output_bytes: 4_096,
        machines,
    }
}

fn accel(
    device_id: &str,
    kind: AcceleratorKind,
    vram_mib: (u64, u64),
    compute_util_permille: u16,
    unified_memory_pool: bool,
    hotplug: (HotplugState, u64),
) -> AcceleratorGresDescriptor {
    AcceleratorGresDescriptor {
        device_id: device_id.to_owned(),
        kind,
        label: Some(format!("{kind:?}")),
        vram_total_mib: vram_mib.0,
        vram_used_mib: vram_mib.1,
        compute_util_permille,
        unified_memory_pool,
        hotplug_state: hotplug.0,
        generation_epoch: hotplug.1,
    }
}

fn offer(
    host_id: &str,
    observed_at_ms: u64,
    accelerators: Vec<AcceleratorGresDescriptor>,
    warm_model_digests: BTreeSet<String>,
    kv_cache_prefixes: BTreeSet<String>,
    peer_links: Vec<InterconnectLink>,
) -> ComputeOfferV1 {
    ComputeOfferV1 {
        schema: COMPUTE_OFFER_V1_SCHEMA.to_owned(),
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

fn host_pressure(cpu: u16, mem: u16, observed_at_ms: u64, offer: ComputeOfferV1) -> HostPressure {
    HostPressure {
        cpu_permille: cpu,
        memory_permille: mem,
        gpu_permille: None,
        observed_at_ms,
        compute_offer: None,
    }
    .with_compute_offer(offer)
}

#[test]
fn validates_compute_offer_and_derives_backward_compatible_gpu_permille() -> Result<(), String> {
    let now = 100_000;
    let valid = offer(
        "aspen3",
        now,
        vec![
            accel(
                "rocm0",
                AcceleratorKind::AmdRocmGpu,
                (102_400, 20_480),
                300,
                true,
                (HotplugState::Attached, 1),
            ),
            accel(
                "cuda-egpu0",
                AcceleratorKind::NvidiaCudaGpu,
                (16_384, 12_288),
                500,
                false,
                (HotplugState::Attached, 2),
            ),
            accel(
                "cuda-detached",
                AcceleratorKind::NvidiaCudaGpu,
                (16_384, 16_384),
                1_000,
                false,
                (HotplugState::Detached, 1),
            ),
        ],
        BTreeSet::from([digest('a')]),
        BTreeSet::from(["qwen3-32b:sys-v1".to_owned()]),
        vec![InterconnectLink {
            peer_host: "aspen1".to_owned(),
            transport: InterconnectKind::Thunderbolt,
            mtu_bytes: 9_000,
            bandwidth_gbps: 80,
            healthy: true,
        }],
    );
    valid.validate().map_err(str::to_owned)?;
    // Detached device with 1000 permille is ignored; cuda-egpu0 has 12288/16384 = 750 permille.
    assert_eq!(valid.derived_gpu_permille(), Some(750));
    assert_eq!(valid.attached_compute_gpu_count(), 2);

    let pressure = host_pressure(200, 300, now, valid);
    assert_eq!(pressure.gpu_permille, Some(750));
    assert_eq!(pressure.effective_gpu_permille(), Some(750));

    // Legacy JSON without compute_offer deserializes cleanly.
    let legacy_json =
        r#"{"cpu_permille":250,"memory_permille":400,"gpu_permille":150,"observed_at_ms":42000}"#;
    let decoded: HostPressure = serde_json::from_str(legacy_json).map_err(|e| e.to_string())?;
    assert_eq!(decoded.compute_offer, None);
    assert_eq!(decoded.effective_gpu_permille(), Some(150));

    // Fail-closed validation checks.
    let mut bad_schema = offer(
        "aspen1",
        now,
        vec![],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    bad_schema.schema = "wrong.schema.v0".to_owned();
    assert!(bad_schema.validate().is_err());

    let bad_digest = offer(
        "aspen1",
        now,
        vec![],
        BTreeSet::from(["not-a-blake3-digest".to_owned()]),
        BTreeSet::new(),
        vec![],
    );
    assert!(bad_digest.validate().is_err());

    let bad_self_link = offer(
        "aspen1",
        now,
        vec![],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![InterconnectLink {
            peer_host: "aspen1".to_owned(),
            transport: InterconnectKind::Rdma,
            mtu_bytes: 4_096,
            bandwidth_gbps: 100,
            healthy: true,
        }],
    );
    assert!(bad_self_link.validate().is_err());

    let bad_epoch = offer(
        "aspen1",
        now,
        vec![accel(
            "rocm0",
            AcceleratorKind::AmdRocmGpu,
            (16_384, 0),
            0,
            true,
            (HotplugState::Attached, 0),
        )],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    assert!(bad_epoch.validate().is_err());
    Ok(())
}

#[test]
fn heterogeneous_fleet_gres_placement_respects_vram_locality_kv_npu_and_spillover()
-> Result<(), String> {
    let now = 200_000;
    let model_a = digest('a');
    let inv = inventory(vec![
        machine("aspen1", 4),
        machine("aspen2", 4),
        machine("aspen3", 4),
        machine("britton-mac-pro", 4),
        machine("britton-desktop", 4),
        machine("spark-1", 4),
    ]);

    let offer_aspen1 = offer(
        "aspen1",
        now,
        vec![accel(
            "rocm0",
            AcceleratorKind::AmdRocmGpu,
            (98_304, 8_192),
            150,
            true,
            (HotplugState::Attached, 1),
        )],
        BTreeSet::from([model_a.clone()]),
        BTreeSet::from(["prefix-repo-kiln".to_owned()]),
        vec![InterconnectLink {
            peer_host: "aspen3".to_owned(),
            transport: InterconnectKind::Thunderbolt,
            mtu_bytes: 9_000,
            bandwidth_gbps: 80,
            healthy: true,
        }],
    );
    let offer_aspen2 = offer(
        "aspen2",
        now,
        vec![
            accel(
                "rocm0",
                AcceleratorKind::AmdRocmGpu,
                (49_152, 4_096),
                100,
                true,
                (HotplugState::Attached, 1),
            ),
            accel(
                "xdna0",
                AcceleratorKind::AmdXdnaNpu,
                (8_192, 512),
                50,
                true,
                (HotplugState::Attached, 1),
            ),
        ],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![InterconnectLink {
            peer_host: "aspen1".to_owned(),
            transport: InterconnectKind::Ethernet,
            mtu_bytes: 1_500,
            bandwidth_gbps: 10,
            healthy: true,
        }],
    );
    let offer_aspen3 = offer(
        "aspen3",
        now,
        vec![accel(
            "rocm0",
            AcceleratorKind::AmdRocmGpu,
            (102_400, 4_096),
            100,
            true,
            (HotplugState::Attached, 1),
        )],
        BTreeSet::from([model_a.clone()]),
        BTreeSet::new(),
        vec![InterconnectLink {
            peer_host: "aspen1".to_owned(),
            transport: InterconnectKind::Thunderbolt,
            mtu_bytes: 9_000,
            bandwidth_gbps: 80,
            healthy: true,
        }],
    );
    let offer_mac = offer(
        "britton-mac-pro",
        now,
        vec![
            accel(
                "g14d0",
                AcceleratorKind::AppleG14dGpu,
                (63_488, 8_192),
                100,
                true,
                (HotplugState::Attached, 1),
            ),
            accel(
                "amx0",
                AcceleratorKind::AppleAmx,
                (196_608, 16_384),
                50,
                true,
                (HotplugState::Attached, 1),
            ),
            accel(
                "avd0",
                AcceleratorKind::AvdMediaEncoder,
                (4_096, 0),
                10,
                true,
                (HotplugState::Attached, 1),
            ),
        ],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    let offer_desktop = offer(
        "britton-desktop",
        now,
        vec![
            accel(
                "tt-p150a-0",
                AcceleratorKind::TenstorrentBlackhole,
                (32_768, 2_048),
                80,
                false,
                (HotplugState::Attached, 1),
            ),
            accel(
                "tt-p150a-1",
                AcceleratorKind::TenstorrentBlackhole,
                (32_768, 2_048),
                80,
                false,
                (HotplugState::Attached, 1),
            ),
        ],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    let offer_spark = offer(
        "spark-1",
        now,
        vec![accel(
            "gb10-0",
            AcceleratorKind::NvidiaGb10,
            (131_072, 8_192),
            120,
            true,
            (HotplugState::Attached, 1),
        )],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );

    let summary = summarize_fleet_gres([
        &offer_aspen1,
        &offer_aspen2,
        &offer_aspen3,
        &offer_mac,
        &offer_desktop,
        &offer_spark,
    ]);
    // 1 (aspen1) + 2 (aspen2) + 1 (aspen3) + 2 (mac g14d+amx; avd excluded from compute) + 2 (desktop p150a) + 1 (spark) = 9
    assert_eq!(summary.fleet_max_gpus, 9);
    assert_eq!(summary.attached_accelerators, 10);
    assert_eq!(summary.rdma_tb_links, 2);

    let mut occ = Occupancy::default();
    for host in [
        "aspen1",
        "aspen2",
        "aspen3",
        "britton-mac-pro",
        "britton-desktop",
        "spark-1",
    ] {
        occ.machines
            .insert(host.to_owned(), MachineLoad::Available(BTreeMap::new()));
    }
    occ.pressure.insert(
        "aspen1".to_owned(),
        host_pressure(300, 300, now, offer_aspen1),
    );
    occ.pressure.insert(
        "aspen2".to_owned(),
        host_pressure(100, 100, now, offer_aspen2),
    );
    occ.pressure.insert(
        "aspen3".to_owned(),
        host_pressure(200, 200, now, offer_aspen3),
    );
    occ.pressure.insert(
        "britton-mac-pro".to_owned(),
        host_pressure(100, 150, now, offer_mac),
    );
    occ.pressure.insert(
        "britton-desktop".to_owned(),
        host_pressure(100, 150, now, offer_desktop),
    );
    occ.pressure.insert(
        "spark-1".to_owned(),
        host_pressure(100, 150, now, offer_spark),
    );

    let policy = PressurePolicy::default();

    // 1. Warm Bao CAS digest + KV prefix affinity picks aspen1 even though aspen3 has slightly lower CPU.
    let warm_req = WorkloadGresRequirement {
        profile: WorkloadProfile::LlmInference,
        preferred_kinds: vec![AcceleratorKind::AmdRocmGpu],
        require_preferred_kind: true,
        min_vram_mib: 65_536,
        prefer_unified_memory: true,
        model_weight_digest: Some(model_a),
        kv_cache_prefix: Some("prefix-repo-kiln".to_owned()),
        allow_multi_node_spillover: false,
    };
    let decision = place_with_gres(&GresPlacementInput {
        inventory: &inv,
        occupancy: &occ,
        kind_preferences: &[AgentKind::Omp],
        requirement: &warm_req,
        now_ms: now,
        policy: &policy,
        fleet_pressure: None,
    })
    .ok_or_else(|| "expected placement for warm LLM request".to_owned())?;
    assert_eq!(decision.machine, "aspen1");
    assert!(decision.warm_model_hit);
    assert!(decision.kv_cache_hit);
    assert!(decision.spillover_peers.is_empty());

    // 2. Audio/embedding workload prefers XDNA 2 NPU on aspen2.
    let npu_req = WorkloadGresRequirement {
        profile: WorkloadProfile::AudioEmbedding,
        min_vram_mib: 2_048,
        ..WorkloadGresRequirement::default()
    };
    let npu_decision = place_with_gres(&GresPlacementInput {
        inventory: &inv,
        occupancy: &occ,
        kind_preferences: &[AgentKind::Omp],
        requirement: &npu_req,
        now_ms: now,
        policy: &policy,
        fleet_pressure: None,
    })
    .ok_or_else(|| "expected NPU placement".to_owned())?;
    assert_eq!(npu_decision.machine, "aspen2");
    assert_eq!(
        npu_decision.accelerator_kind,
        Some(AcceleratorKind::AmdXdnaNpu)
    );

    // 3. Media transcode routes to AvdMediaEncoder on britton-mac-pro.
    let media_req = WorkloadGresRequirement {
        profile: WorkloadProfile::MediaTranscode,
        min_vram_mib: 1_024,
        ..WorkloadGresRequirement::default()
    };
    let media_decision = place_with_gres(&GresPlacementInput {
        inventory: &inv,
        occupancy: &occ,
        kind_preferences: &[AgentKind::Omp],
        requirement: &media_req,
        now_ms: now,
        policy: &policy,
        fleet_pressure: None,
    })
    .ok_or_else(|| "expected media encoder placement".to_owned())?;
    assert_eq!(media_decision.machine, "britton-mac-pro");
    assert_eq!(
        media_decision.accelerator_kind,
        Some(AcceleratorKind::AvdMediaEncoder)
    );

    // 4. Multi-node RDMA/TB spillover: 160 GiB ROCm requirement cannot fit on any single ROCm node
    //    (aspen1 ~88 GiB free, aspen3 ~96 GiB free), so it spills over Thunderbolt between aspen1 & aspen3.
    let spill_req = WorkloadGresRequirement {
        profile: WorkloadProfile::LlmTraining,
        preferred_kinds: vec![AcceleratorKind::AmdRocmGpu],
        require_preferred_kind: true,
        min_vram_mib: 163_840,
        prefer_unified_memory: true,
        model_weight_digest: None,
        kv_cache_prefix: None,
        allow_multi_node_spillover: true,
    };
    let spill_decision = place_with_gres(&GresPlacementInput {
        inventory: &inv,
        occupancy: &occ,
        kind_preferences: &[AgentKind::Omp],
        requirement: &spill_req,
        now_ms: now,
        policy: &policy,
        fleet_pressure: None,
    })
    .ok_or_else(|| "expected RDMA/TB spillover placement".to_owned())?;
    assert!(spill_decision.machine == "aspen1" || spill_decision.machine == "aspen3");
    assert_eq!(spill_decision.spillover_peers.len(), 1);

    // Without allow_multi_node_spillover, the same 160 GiB ROCm request fails closed.
    let mut no_spill_req = spill_req;
    no_spill_req.allow_multi_node_spillover = false;
    assert_eq!(
        place_with_gres(&GresPlacementInput {
            inventory: &inv,
            occupancy: &occ,
            kind_preferences: &[AgentKind::Omp],
            requirement: &no_spill_req,
            now_ms: now,
            policy: &policy,
            fleet_pressure: None,
        }),
        None
    );
    Ok(())
}

#[test]
fn hotplug_rtx5080_admits_on_attach_and_gracefully_evicts_and_replaces_on_disconnect()
-> Result<(), String> {
    let now = 300_000;
    let inv = inventory(vec![machine("aspen3", 4), machine("spark-1", 4)]);
    let policy = PressurePolicy::default();

    let aspen3_before = offer(
        "aspen3",
        now - 1_000,
        vec![accel(
            "rocm0",
            AcceleratorKind::AmdRocmGpu,
            (102_400, 8_192),
            100,
            true,
            (HotplugState::Attached, 1),
        )],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    let aspen3_with_rtx = offer(
        "aspen3",
        now,
        vec![
            accel(
                "rocm0",
                AcceleratorKind::AmdRocmGpu,
                (102_400, 8_192),
                100,
                true,
                (HotplugState::Attached, 1),
            ),
            accel(
                "usb4-rtx5080",
                AcceleratorKind::NvidiaCudaGpu,
                (16_384, 0),
                0,
                false,
                (HotplugState::Attached, 1),
            ),
        ],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    let spark_offer = offer(
        "spark-1",
        now,
        vec![accel(
            "gb10-0",
            AcceleratorKind::NvidiaGb10,
            (131_072, 4_096),
            50,
            true,
            (HotplugState::Attached, 1),
        )],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );

    let mut occ = Occupancy::default();
    occ.machines
        .insert("aspen3".to_owned(), MachineLoad::Available(BTreeMap::new()));
    occ.machines.insert(
        "spark-1".to_owned(),
        MachineLoad::Available(BTreeMap::new()),
    );
    occ.pressure.insert(
        "aspen3".to_owned(),
        host_pressure(150, 200, now, aspen3_with_rtx.clone()),
    );
    occ.pressure.insert(
        "spark-1".to_owned(),
        host_pressure(150, 200, now, spark_offer.clone()),
    );

    // Step 1: Hot-plug USB4 RTX 5080 attaches -> auto-admitted!
    let prev = BTreeMap::from([
        ("aspen3".to_owned(), aspen3_before),
        ("spark-1".to_owned(), spark_offer.clone()),
    ]);
    let curr_attached = BTreeMap::from([
        ("aspen3".to_owned(), aspen3_with_rtx.clone()),
        ("spark-1".to_owned(), spark_offer.clone()),
    ]);
    let admitted = reconcile_hotplug_offers(&HotplugReconcileInput {
        previous_offers: &prev,
        current_offers: &curr_attached,
        active_leases: &[],
        inventory: &inv,
        occupancy: &occ,
        kind_preferences: &[AgentKind::Omp],
        now_ms: now,
        policy: &policy,
    });
    assert!(admitted.iter().any(|t| matches!(
        t,
        HotplugTransition::Admitted {
            host_id,
            device_id,
            kind: AcceleratorKind::NvidiaCudaGpu,
            generation_epoch: 1,
            vram_total_mib: 16_384,
        } if host_id == "aspen3" && device_id == "usb4-rtx5080"
    )));

    // Step 2: USB4 RTX 5080 disconnects -> active lease cleanly evicted and re-placed onto spark-1.
    let mut aspen3_detached = aspen3_with_rtx.clone();
    if let Some(rtx) = aspen3_detached
        .accelerators
        .iter_mut()
        .find(|a| a.device_id == "usb4-rtx5080")
    {
        rtx.hotplug_state = HotplugState::Detached;
    }
    let curr_detached = BTreeMap::from([
        ("aspen3".to_owned(), aspen3_detached),
        ("spark-1".to_owned(), spark_offer),
    ]);
    let active_lease = ActiveAcceleratorLease {
        lease_id: "lease-cuda-01".to_owned(),
        host_id: "aspen3".to_owned(),
        device_id: "usb4-rtx5080".to_owned(),
        kind: AcceleratorKind::NvidiaCudaGpu,
        generation_epoch: 1,
        requirement: WorkloadGresRequirement {
            profile: WorkloadProfile::LlmInference,
            preferred_kinds: vec![AcceleratorKind::NvidiaCudaGpu, AcceleratorKind::NvidiaGb10],
            require_preferred_kind: true,
            min_vram_mib: 12_288,
            ..WorkloadGresRequirement::default()
        },
    };
    let evicted = reconcile_hotplug_offers(&HotplugReconcileInput {
        previous_offers: &curr_attached,
        current_offers: &curr_detached,
        active_leases: &[active_lease],
        inventory: &inv,
        occupancy: &occ,
        kind_preferences: &[AgentKind::Omp],
        now_ms: now + 500,
        policy: &policy,
    });
    let evict_transition = evicted
        .into_iter()
        .find_map(|t| match t {
            HotplugTransition::EvictLease {
                lease_id,
                from_host,
                device_id,
                reason,
                replacement,
            } => Some((lease_id, from_host, device_id, reason, replacement)),
            _ => None,
        })
        .ok_or_else(|| "expected EvictLease transition".to_owned())?;
    assert_eq!(evict_transition.0, "lease-cuda-01");
    assert_eq!(evict_transition.1, "aspen3");
    assert_eq!(evict_transition.2, "usb4-rtx5080");
    assert_eq!(evict_transition.3, HotplugEvictionReason::DeviceDetached);
    let replacement = evict_transition
        .4
        .ok_or_else(|| "expected clean replacement placement on spark-1".to_owned())?;
    assert_eq!(replacement.machine, "spark-1");
    assert_eq!(
        replacement.accelerator_kind,
        Some(AcceleratorKind::NvidiaGb10)
    );
    Ok(())
}

#[test]
fn b2_vram_pressure_permille_uses_u128_and_enforces_exact_vram_bound() -> Result<(), String> {
    // Even at u64::MAX, u128 arithmetic computes 1000 permille (never saturating down to 1).
    let huge = accel(
        "rocm0",
        AcceleratorKind::AmdRocmGpu,
        (u64::MAX, u64::MAX),
        0,
        false,
        (HotplugState::Attached, 1),
    );
    assert_eq!(huge.vram_pressure_permille(), MAX_PRESSURE_PERMILLE);
    assert!(huge.validate().is_err());

    // Exact boundary MAX_EXACT_VRAM_MIB is admitted and accurate.
    let at_bound = accel(
        "rocm0",
        AcceleratorKind::AmdRocmGpu,
        (MAX_EXACT_VRAM_MIB, MAX_EXACT_VRAM_MIB / 2),
        0,
        true,
        (HotplugState::Attached, 1),
    );
    at_bound.validate().map_err(str::to_owned)?;
    assert_eq!(at_bound.vram_pressure_permille(), 499);

    let over_bound = accel(
        "rocm0",
        AcceleratorKind::AmdRocmGpu,
        (MAX_EXACT_VRAM_MIB + 1, 0),
        0,
        true,
        (HotplugState::Attached, 1),
    );
    assert!(over_bound.validate().is_err());
    Ok(())
}

#[test]
fn b3_hotplug_monotonicity_prevents_stale_readmission_double_booking_and_kind_drift()
-> Result<(), String> {
    let now = 400_000;
    let inv = inventory(vec![machine("aspen3", 4), machine("spark-1", 2)]);
    let policy = PressurePolicy::default();

    // Previous offer: revision 5, topology 3, usb4-rtx5080 detached at epoch 2.
    let mut prev_aspen3 = offer(
        "aspen3",
        now - 1_000,
        vec![accel(
            "usb4-rtx5080",
            AcceleratorKind::NvidiaCudaGpu,
            (16_384, 0),
            0,
            false,
            (HotplugState::Detached, 2),
        )],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    prev_aspen3.revision = 5;
    prev_aspen3.topology_generation = 3;

    // 1. Stale replay with lower revision (4 < 5) attempting to re-attach at epoch 1 is ignored.
    let mut stale_rev = offer(
        "aspen3",
        now,
        vec![accel(
            "usb4-rtx5080",
            AcceleratorKind::NvidiaCudaGpu,
            (16_384, 0),
            0,
            false,
            (HotplugState::Attached, 1),
        )],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    stale_rev.revision = 4;
    stale_rev.topology_generation = 3;

    let mut occ = Occupancy::default();
    occ.machines
        .insert("aspen3".to_owned(), MachineLoad::Available(BTreeMap::new()));
    occ.machines.insert(
        "spark-1".to_owned(),
        MachineLoad::Available(BTreeMap::new()),
    );

    let replay_transitions = reconcile_hotplug_offers(&HotplugReconcileInput {
        previous_offers: &BTreeMap::from([("aspen3".to_owned(), prev_aspen3.clone())]),
        current_offers: &BTreeMap::from([("aspen3".to_owned(), stale_rev)]),
        active_leases: &[],
        inventory: &inv,
        occupancy: &occ,
        kind_preferences: &[AgentKind::Omp],
        now_ms: now,
        policy: &policy,
    });
    assert!(
        replay_transitions.is_empty(),
        "stale revision replay must not re-admit detached device"
    );

    // 2. Newer revision (6) with regressed device epoch (1 < 2) must retain detached epoch 2.
    let mut regressed_epoch = offer(
        "aspen3",
        now,
        vec![accel(
            "usb4-rtx5080",
            AcceleratorKind::NvidiaCudaGpu,
            (16_384, 0),
            0,
            false,
            (HotplugState::Attached, 1),
        )],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    regressed_epoch.revision = 6;
    regressed_epoch.topology_generation = 3;
    let regressed_transitions = reconcile_hotplug_offers(&HotplugReconcileInput {
        previous_offers: &BTreeMap::from([("aspen3".to_owned(), prev_aspen3.clone())]),
        current_offers: &BTreeMap::from([("aspen3".to_owned(), regressed_epoch)]),
        active_leases: &[],
        inventory: &inv,
        occupancy: &occ,
        kind_preferences: &[AgentKind::Omp],
        now_ms: now,
        policy: &policy,
    });
    assert!(
        regressed_transitions.is_empty(),
        "regressed per-device epoch must not re-admit detached device"
    );

    // 3. Kind mismatch on same device_id/epoch evicts active lease with KindChanged.
    let mut kind_drifted = offer(
        "aspen3",
        now,
        vec![accel(
            "usb4-rtx5080",
            AcceleratorKind::AmdRocmGpu,
            (16_384, 0),
            0,
            false,
            (HotplugState::Attached, 3),
        )],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    kind_drifted.revision = 6;
    kind_drifted.topology_generation = 3;
    let kind_lease = ActiveAcceleratorLease {
        lease_id: "lease-kind-check".to_owned(),
        host_id: "aspen3".to_owned(),
        device_id: "usb4-rtx5080".to_owned(),
        kind: AcceleratorKind::NvidiaCudaGpu,
        generation_epoch: 3,
        requirement: WorkloadGresRequirement {
            profile: WorkloadProfile::LlmInference,
            preferred_kinds: vec![AcceleratorKind::NvidiaCudaGpu],
            require_preferred_kind: true,
            min_vram_mib: 8_192,
            ..WorkloadGresRequirement::default()
        },
    };
    let kind_transitions = reconcile_hotplug_offers(&HotplugReconcileInput {
        previous_offers: &BTreeMap::from([("aspen3".to_owned(), prev_aspen3.clone())]),
        current_offers: &BTreeMap::from([("aspen3".to_owned(), kind_drifted)]),
        active_leases: &[kind_lease],
        inventory: &inv,
        occupancy: &occ,
        kind_preferences: &[AgentKind::Omp],
        now_ms: now,
        policy: &policy,
    });
    assert!(kind_transitions.iter().any(|t| matches!(
        t,
        HotplugTransition::EvictLease {
            lease_id,
            reason: HotplugEvictionReason::KindChanged,
            ..
        } if lease_id == "lease-kind-check"
    )));

    // 4. Multi-lease eviction accounts for VRAM headroom & slots across replacements (no double-booking).
    let spark_offer = offer(
        "spark-1",
        now,
        vec![accel(
            "gb10-0",
            AcceleratorKind::NvidiaGb10,
            (16_384, 0),
            100,
            true,
            (HotplugState::Attached, 1),
        )],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    occ.pressure.insert(
        "aspen3".to_owned(),
        host_pressure(100, 100, now, prev_aspen3.clone()),
    );
    occ.pressure.insert(
        "spark-1".to_owned(),
        host_pressure(100, 100, now, spark_offer.clone()),
    );
    let make_lease = |id: &str| ActiveAcceleratorLease {
        lease_id: id.to_owned(),
        host_id: "aspen3".to_owned(),
        device_id: "usb4-rtx5080".to_owned(),
        kind: AcceleratorKind::NvidiaCudaGpu,
        generation_epoch: 2,
        requirement: WorkloadGresRequirement {
            profile: WorkloadProfile::LlmInference,
            preferred_kinds: vec![AcceleratorKind::NvidiaCudaGpu, AcceleratorKind::NvidiaGb10],
            require_preferred_kind: true,
            min_vram_mib: 12_288,
            ..WorkloadGresRequirement::default()
        },
    };
    let multi_evict = reconcile_hotplug_offers(&HotplugReconcileInput {
        previous_offers: &BTreeMap::from([
            ("aspen3".to_owned(), prev_aspen3.clone()),
            ("spark-1".to_owned(), spark_offer.clone()),
        ]),
        current_offers: &BTreeMap::from([
            ("aspen3".to_owned(), prev_aspen3),
            ("spark-1".to_owned(), spark_offer),
        ]),
        active_leases: &[make_lease("lease-1"), make_lease("lease-2")],
        inventory: &inv,
        occupancy: &occ,
        kind_preferences: &[AgentKind::Omp],
        now_ms: now,
        policy: &policy,
    });
    let replacements: Vec<(&str, Option<&GresPlacementDecision>)> = multi_evict
        .iter()
        .filter_map(|t| match t {
            HotplugTransition::EvictLease {
                lease_id,
                replacement,
                ..
            } => Some((lease_id.as_str(), replacement.as_ref())),
            _ => None,
        })
        .collect();
    assert_eq!(replacements.len(), 2);
    // First 12 GiB lease consumes 12 of spark-1's 16 GiB; second 12 GiB lease cannot double-book.
    assert!(replacements.first().is_some_and(|(_, r)| r.is_some()));
    assert!(replacements.get(1).is_some_and(|(_, r)| r.is_none()));
    Ok(())
}

#[test]
fn b4_spillover_peers_enforce_require_fresh_pressure() {
    let now = 500_000;
    let stale_ts = now - crate::DEFAULT_PRESSURE_TTL_MS - 1_000;
    let inv = inventory(vec![machine("aspen1", 4), machine("aspen3", 4)]);
    let offer_aspen1 = offer(
        "aspen1",
        now,
        vec![accel(
            "rocm0",
            AcceleratorKind::AmdRocmGpu,
            (98_304, 8_192),
            100,
            true,
            (HotplugState::Attached, 1),
        )],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![InterconnectLink {
            peer_host: "aspen3".to_owned(),
            transport: InterconnectKind::Thunderbolt,
            mtu_bytes: 9_000,
            bandwidth_gbps: 80,
            healthy: true,
        }],
    );
    let offer_aspen3 = offer(
        "aspen3",
        stale_ts,
        vec![accel(
            "rocm0",
            AcceleratorKind::AmdRocmGpu,
            (102_400, 4_096),
            100,
            true,
            (HotplugState::Attached, 1),
        )],
        BTreeSet::new(),
        BTreeSet::new(),
        vec![],
    );
    let mut occ = Occupancy::default();
    occ.machines
        .insert("aspen1".to_owned(), MachineLoad::Available(BTreeMap::new()));
    occ.machines
        .insert("aspen3".to_owned(), MachineLoad::Available(BTreeMap::new()));
    occ.pressure.insert(
        "aspen1".to_owned(),
        host_pressure(100, 100, now, offer_aspen1),
    );
    occ.pressure.insert(
        "aspen3".to_owned(),
        host_pressure(100, 100, stale_ts, offer_aspen3),
    );

    let req = WorkloadGresRequirement {
        profile: WorkloadProfile::LlmTraining,
        preferred_kinds: vec![AcceleratorKind::AmdRocmGpu],
        require_preferred_kind: true,
        min_vram_mib: 163_840,
        allow_multi_node_spillover: true,
        ..WorkloadGresRequirement::default()
    };

    // With require_fresh_pressure = true, stale spillover peer aspen3 is rejected fail-closed.
    let strict_policy = PressurePolicy {
        require_fresh_pressure: true,
        ..PressurePolicy::default()
    };
    assert_eq!(
        place_with_gres(&GresPlacementInput {
            inventory: &inv,
            occupancy: &occ,
            kind_preferences: &[AgentKind::Omp],
            requirement: &req,
            now_ms: now,
            policy: &strict_policy,
            fleet_pressure: None,
        }),
        None
    );

    // With require_fresh_pressure = false, spillover succeeds.
    let relaxed_policy = PressurePolicy::default();
    let placed = place_with_gres(&GresPlacementInput {
        inventory: &inv,
        occupancy: &occ,
        kind_preferences: &[AgentKind::Omp],
        requirement: &req,
        now_ms: now,
        policy: &relaxed_policy,
        fleet_pressure: None,
    });
    assert!(placed.is_some());
}
