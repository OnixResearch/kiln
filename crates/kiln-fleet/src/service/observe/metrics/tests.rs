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
    };
    assert!(super::project_host_control_observation("aspen3", &bad_pressure).is_err());
    Ok(())
}
