//! Unit tests for bounded host pressure probing, LRU caching, and projection.

#[test]
fn parses_combined_probe_with_and_without_gpu() {
    let with_gpu = "CPUS:16\n\
LOADAVG:8.00 6.20 5.10 4/500 999\n\
MEMINFO\n\
MemTotal:       32768000 kB\n\
MemAvailable:   16384000 kB\n\
GPU\n\
40, 12288, 24576\n";
    assert_eq!(
        super::parse_combined_probe_output(with_gpu, 55_000),
        Ok(kiln_adapter_herdr::HostPressure {
            cpu_permille: 500,
            memory_permille: 500,
            gpu_permille: Some(500),
            observed_at_ms: 55_000,
            compute_offer: None,
        })
    );

    let no_gpu = "CPUS:8\n\
LOADAVG:2.00 1.00 1.00\n\
MEMINFO\n\
MemTotal:       16000000 kB\n\
MemAvailable:   12000000 kB\n\
GPU\n";
    assert_eq!(
        super::parse_combined_probe_output(no_gpu, 55_000),
        Ok(kiln_adapter_herdr::HostPressure {
            cpu_permille: 250,
            memory_permille: 250,
            gpu_permille: None,
            observed_at_ms: 55_000,
            compute_offer: None,
        })
    );
}

#[test]
fn rejects_incomplete_or_corrupt_probe_output() {
    assert!(super::parse_combined_probe_output("", 1_000).is_err());
    assert!(super::parse_combined_probe_output("CPUS:0\nLOADAVG:1.0\nMEMINFO\n", 1_000).is_err());
    assert!(
        super::parse_combined_probe_output(
            "CPUS:4\nLOADAVG:1.0\nMEMINFO\nMemTotal: 100 kB\nMemAvailable: 50 kB\nGPU\n120, 1, 2\n",
            1_000,
        )
        .is_err()
    );
}

#[test]
fn pressure_cache_enforces_bounded_lru_capacity_and_ttl() -> Result<(), String> {
    let cache = super::PressureCache::with_capacity(2)?;
    let sample = |observed_at_ms| kiln_adapter_herdr::HostPressure {
        cpu_permille: 250,
        memory_permille: 400,
        gpu_permille: None,
        observed_at_ms,
        compute_offer: None,
    };

    assert!(cache.insert("aspen1".to_owned(), sample(10_000)));
    assert!(cache.insert("aspen2".to_owned(), sample(20_000)));
    assert_eq!(cache.len(), 2);

    // Touch aspen1 so aspen2 becomes the LRU entry.
    assert_eq!(cache.get("aspen1"), Some(sample(10_000)));
    assert!(cache.insert("aspen3".to_owned(), sample(30_000)));
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.get("aspen2"), None);
    assert_eq!(cache.get("aspen1"), Some(sample(10_000)));
    assert_eq!(cache.get("aspen3"), Some(sample(30_000)));

    // Snapshot evicts entries older than TTL while keeping fresh ones.
    let snapshot =
        cache.snapshot_fresh(&["aspen1", "aspen3"], 105_000, super::PRESSURE_STALE_TTL_MS);
    assert!(!snapshot.contains_key("aspen1"));
    assert_eq!(snapshot.get("aspen3"), Some(&sample(30_000)));
    assert_eq!(cache.len(), 1);

    cache.clear();
    assert!(cache.is_empty());

    // Negative: invalid shard sizing fails closed.
    assert!(super::lru::PressureCache::with_bounds(10, 0, 1).is_err());
    assert!(super::lru::PressureCache::with_bounds(10, 1, 0).is_err());
    Ok(())
}

#[test]
fn projects_host_pressure_to_host_control_observation_and_rejects_invalid() -> Result<(), String> {
    let healthy = kiln_adapter_herdr::HostPressure {
        cpu_permille: 250,
        memory_permille: 400,
        gpu_permille: Some(150),
        observed_at_ms: 42_000,
        compute_offer: None,
    };
    let obs = super::project_host_control_observation("aspen3", &healthy)
        .map_err(|error| format!("projection failed: {error:?}"))?;
    assert_eq!(obs.selector.host_id(), "aspen3");
    assert_eq!(obs.selector.revision(), 42_000);
    assert_eq!(
        obs.resource.status(),
        Some(host_control_core::HostSemanticStatus::Running)
    );
    assert_eq!(obs.snapshot.host_id(), "aspen3");
    assert_eq!(
        obs.output.visible_text(),
        "cpu_permille=250 memory_permille=400 gpu_permille=150 observed_at_ms=42000"
    );
    let serialized_wire = serde_json::to_string(&obs.selector_wire)
        .map_err(|error| format!("serialize selector wire failed: {error}"))?;
    let roundtrip: host_control_core::wire::SelectorWire =
        serde_json::from_str(&serialized_wire)
            .map_err(|error| format!("deserialize selector wire failed: {error}"))?;
    assert_eq!(roundtrip, obs.selector_wire);
    assert!(roundtrip.validate().is_ok());

    let contended = kiln_adapter_herdr::HostPressure {
        cpu_permille: 950,
        memory_permille: 300,
        gpu_permille: None,
        observed_at_ms: 43_000,
        compute_offer: None,
    };
    let contended_obs = super::project_host_control_observation("aspen1", &contended)
        .map_err(|error| format!("contended projection failed: {error:?}"))?;
    assert_eq!(
        contended_obs.resource.status(),
        Some(host_control_core::HostSemanticStatus::Waiting)
    );
    assert_eq!(
        super::to_host_control_snapshot("aspen1", &contended).map(|snapshot| snapshot.revision()),
        Ok(43_000)
    );

    // Negative: invalid machine labels and out-of-range pressure values fail closed.
    assert!(super::project_host_control_observation("", &healthy).is_err());
    assert!(super::project_host_control_observation("   ", &healthy).is_err());
    assert!(super::project_host_control_observation("aspen\0bad", &healthy).is_err());
    assert!(super::project_host_control_observation(&"x".repeat(9_000), &healthy).is_err());
    let bad_pressure = kiln_adapter_herdr::HostPressure {
        cpu_permille: 1_001,
        memory_permille: 100,
        gpu_permille: None,
        observed_at_ms: 44_000,
        compute_offer: None,
    };
    assert!(super::project_host_control_observation("aspen3", &bad_pressure).is_err());
    Ok(())
}

#[test]
fn parses_compute_offer_v1_in_combined_probe_and_projects_gres_observation() -> Result<(), String> {
    let offer_json = serde_json::json!({
        "schema": "molten.compute.offer.v1",
        "host_id": "aspen3",
        "revision": 4,
        "topology_generation": 2,
        "observed_at_ms": 60_000,
        "accelerators": [
            {
                "device_id": "rocm0",
                "kind": "amd_rocm_gpu",
                "label": "Radeon 8060S",
                "vram_total_mib": 102400,
                "vram_used_mib": 20480,
                "compute_util_permille": 250,
                "unified_memory_pool": true,
                "hotplug_state": "attached",
                "generation_epoch": 1
            },
            {
                "device_id": "usb4-rtx5080",
                "kind": "nvidia_cuda_gpu",
                "label": "RTX 5080 eGPU",
                "vram_total_mib": 16384,
                "vram_used_mib": 8192,
                "compute_util_permille": 600,
                "unified_memory_pool": false,
                "hotplug_state": "attached",
                "generation_epoch": 3
            }
        ],
        "warm_model_digests": [format!("blake3:{}", "c".repeat(64))],
        "kv_cache_prefixes": ["qwen3:sys"],
        "peer_links": [
            {
                "peer_host": "aspen1",
                "transport": "thunderbolt",
                "mtu_bytes": 9000,
                "bandwidth_gbps": 80,
                "healthy": true
            }
        ]
    });
    let combined = format!(
        "CPUS:32\nLOADAVG:4.00 3.00 2.00\nMEMINFO\nMemTotal: 104857600 kB\nMemAvailable: 78643200 kB\nGPU\nCOMPUTE_OFFER\n{offer_json}\n"
    );
    let parsed = super::parse_combined_probe_output(&combined, 60_000)?;
    assert_eq!(parsed.cpu_permille, 125);
    assert_eq!(parsed.memory_permille, 250);
    // Derived cleanly from attached compute accelerators (RTX 5080 at 600 permille).
    assert_eq!(parsed.gpu_permille, Some(600));
    assert_eq!(parsed.effective_gpu_permille(), Some(600));
    let offer = parsed
        .compute_offer
        .as_ref()
        .ok_or_else(|| "expected embedded compute_offer".to_owned())?;
    assert_eq!(offer.attached_compute_gpu_count(), 2);
    assert_eq!(offer.attached_vram_headroom_mib(), 90_112);

    let obs = super::project_host_control_observation("aspen3", &parsed)
        .map_err(|error| format!("gres projection failed: {error:?}"))?;
    assert_eq!(
        obs.output.visible_text(),
        "cpu_permille=125 memory_permille=250 gpu_permille=600 observed_at_ms=60000 gres_gpus=2 gres_vram_headroom_mib=90112"
    );
    assert_eq!(
        obs.resource.status(),
        Some(host_control_core::HostSemanticStatus::Running)
    );

    // Negative: malformed COMPUTE_OFFER fails closed.
    let bad_offer = "CPUS:8\nLOADAVG:1.0\nMEMINFO\nMemTotal: 1000 kB\nMemAvailable: 500 kB\nGPU\nCOMPUTE_OFFER\n{\"schema\":\"bad\"}\n";
    assert!(super::parse_combined_probe_output(bad_offer, 60_000).is_err());
    Ok(())
}
