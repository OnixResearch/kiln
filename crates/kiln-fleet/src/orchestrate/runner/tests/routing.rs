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
                },
            ),
            (
                "aspen3".into(),
                kiln_adapter_herdr::HostPressure {
                    cpu_permille: 200,
                    memory_permille: 300,
                    gpu_permille: Some(150),
                    observed_at_ms: now_ms,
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
