fn taint(key: &str, value: &str, effect: super::TaintEffect) -> super::MachineTaint {
    super::MachineTaint {
        key: alloc::string::String::from(key),
        value: alloc::string::String::from(value),
        effect,
    }
}

fn toleration(
    key: &str,
    operator: super::TolerationOperator,
    value: Option<&str>,
    effect: Option<super::TaintEffect>,
) -> super::WorkToleration {
    super::WorkToleration {
        key: alloc::string::String::from(key),
        operator,
        value: value.map(alloc::string::String::from),
        effect,
    }
}

#[test]
fn constants_match_named_defaults() {
    assert_eq!(super::DEFAULT_CPU_SHED_PCT, 90);
    assert_eq!(super::DEFAULT_MEMORY_SHED_PCT, 90);
    assert_eq!(super::DEFAULT_DRAIN_TIMEOUT_MS, 300_000);
}

// r[verify kiln.fleet.pause.skip]
#[test]
fn paused_machine_is_rejected_even_without_taints() {
    let pause = super::PauseState::Paused {
        reason: alloc::string::String::from("rolling-deploy"),
        since_ms: 1_000,
        drain_deadline_ms: 1_000 + super::DEFAULT_DRAIN_TIMEOUT_MS,
    };
    let result = super::evaluate_machine_placement(&pause, &[], &[]);
    assert_eq!(
        result,
        super::SchedulingMatch::RejectHard {
            reason: alloc::string::String::from("machine_paused"),
        }
    );
}

// r[verify kiln.fleet.taints.reject]
#[test]
fn untolerated_no_schedule_taint_rejects_placement() {
    let taints = [taint(
        "hardware",
        "tenstorrent",
        super::TaintEffect::NoSchedule,
    )];
    let result = super::evaluate_machine_placement(&super::PauseState::Active, &taints, &[]);
    assert_eq!(
        result,
        super::SchedulingMatch::RejectHard {
            reason: alloc::string::String::from("untolerated_taint:hardware=tenstorrent"),
        }
    );
}

#[test]
fn equal_toleration_admits_matching_taint_and_rejects_mismatch() {
    let taints = [taint(
        "hardware",
        "tenstorrent",
        super::TaintEffect::NoSchedule,
    )];
    let matching = [toleration(
        "hardware",
        super::TolerationOperator::Equal,
        Some("tenstorrent"),
        Some(super::TaintEffect::NoSchedule),
    )];
    assert_eq!(
        super::evaluate_machine_placement(&super::PauseState::Active, &taints, &matching),
        super::SchedulingMatch::Admit
    );

    let wrong_value = [toleration(
        "hardware",
        super::TolerationOperator::Equal,
        Some("nvidia"),
        Some(super::TaintEffect::NoSchedule),
    )];
    assert_eq!(
        super::evaluate_machine_placement(&super::PauseState::Active, &taints, &wrong_value),
        super::SchedulingMatch::RejectHard {
            reason: alloc::string::String::from("untolerated_taint:hardware=tenstorrent"),
        }
    );

    let wrong_effect = [toleration(
        "hardware",
        super::TolerationOperator::Equal,
        Some("tenstorrent"),
        Some(super::TaintEffect::PreferNoSchedule),
    )];
    assert_eq!(
        super::evaluate_machine_placement(&super::PauseState::Active, &taints, &wrong_effect),
        super::SchedulingMatch::RejectHard {
            reason: alloc::string::String::from("untolerated_taint:hardware=tenstorrent"),
        }
    );
}

#[test]
fn exists_toleration_admits_any_value_when_effect_matches_or_is_none() {
    let taints = [
        taint("hardware", "tenstorrent", super::TaintEffect::NoSchedule),
        taint("pressure", "cpu", super::TaintEffect::PreferNoSchedule),
    ];

    let scoped_exists = [toleration(
        "hardware",
        super::TolerationOperator::Exists,
        None,
        Some(super::TaintEffect::NoSchedule),
    )];
    assert_eq!(
        super::evaluate_machine_placement(&super::PauseState::Active, &taints, &scoped_exists),
        super::SchedulingMatch::DeferSoft {
            taint_key: alloc::string::String::from("pressure"),
        }
    );

    let wildcard_exists = [toleration(
        "",
        super::TolerationOperator::Exists,
        None,
        None,
    )];
    assert_eq!(
        super::evaluate_machine_placement(&super::PauseState::Active, &taints, &wildcard_exists),
        super::SchedulingMatch::Admit
    );
}

#[test]
fn prefer_no_schedule_defers_soft_only_when_no_hard_taints_block() {
    let soft_only = [taint(
        "pressure",
        "cpu",
        super::TaintEffect::PreferNoSchedule,
    )];
    assert_eq!(
        super::evaluate_machine_placement(&super::PauseState::Active, &soft_only, &[]),
        super::SchedulingMatch::DeferSoft {
            taint_key: alloc::string::String::from("pressure"),
        }
    );

    let soft_and_hard = [
        taint("pressure", "cpu", super::TaintEffect::PreferNoSchedule),
        taint("hardware", "gpu", super::TaintEffect::NoSchedule),
    ];
    assert_eq!(
        super::evaluate_machine_placement(&super::PauseState::Active, &soft_and_hard, &[]),
        super::SchedulingMatch::RejectHard {
            reason: alloc::string::String::from("untolerated_taint:hardware=gpu"),
        }
    );
}

#[test]
fn no_execute_taint_evicts_untolerated_running_attempts() {
    let taints = [
        taint("hardware", "tenstorrent", super::TaintEffect::NoSchedule),
        taint("maintenance", "reboot", super::TaintEffect::NoExecute),
    ];
    assert_eq!(
        super::should_evict_running_attempt(&taints, &[]),
        Some(alloc::string::String::from("maintenance"))
    );

    let wrong_effect = [toleration(
        "maintenance",
        super::TolerationOperator::Exists,
        None,
        Some(super::TaintEffect::NoSchedule),
    )];
    assert_eq!(
        super::should_evict_running_attempt(&taints, &wrong_effect),
        Some(alloc::string::String::from("maintenance"))
    );

    let tolerated = [toleration(
        "maintenance",
        super::TolerationOperator::Equal,
        Some("reboot"),
        Some(super::TaintEffect::NoExecute),
    )];
    assert_eq!(
        super::should_evict_running_attempt(&taints, &tolerated),
        None
    );
}

#[test]
fn synthesize_pressure_taints_respects_thresholds_and_none() {
    assert_eq!(
        super::synthesize_pressure_taints(
            None,
            None,
            super::DEFAULT_CPU_SHED_PCT,
            super::DEFAULT_MEMORY_SHED_PCT
        ),
        alloc::vec![]
    );
    assert_eq!(
        super::synthesize_pressure_taints(
            Some(89),
            Some(89),
            super::DEFAULT_CPU_SHED_PCT,
            super::DEFAULT_MEMORY_SHED_PCT
        ),
        alloc::vec![]
    );
    assert_eq!(
        super::synthesize_pressure_taints(
            Some(90),
            Some(95),
            super::DEFAULT_CPU_SHED_PCT,
            super::DEFAULT_MEMORY_SHED_PCT
        ),
        alloc::vec![
            taint("pressure", "memory", super::TaintEffect::NoSchedule),
            taint("pressure", "cpu", super::TaintEffect::PreferNoSchedule),
        ]
    );
}

// r[verify kiln.fleet.fdb.reject]
#[test]
fn admit_disruption_accepts_within_budget_rejects_breach_and_is_idempotent() {
    let budgets = [super::FleetDisruptionBudget {
        name: alloc::string::String::from("aspen-agents"),
        hosts: alloc::vec![
            alloc::string::String::from("aspen1"),
            alloc::string::String::from("aspen3"),
        ],
        max_unavailable: 1,
    }];

    let empty = alloc::collections::BTreeSet::new();
    assert_eq!(super::admit_disruption(&budgets, &empty, "aspen3"), Ok(()));

    let mut one_down = alloc::collections::BTreeSet::new();
    one_down.insert(alloc::string::String::from("aspen3"));

    assert_eq!(
        super::admit_disruption(&budgets, &one_down, "aspen3"),
        Ok(())
    );
    assert_eq!(
        super::admit_disruption(&budgets, &one_down, "britton-desktop"),
        Ok(())
    );
    assert_eq!(
        super::admit_disruption(&budgets, &one_down, "aspen1"),
        Err(super::DisruptionBudgetViolation {
            budget: alloc::string::String::from("aspen-agents"),
            max_unavailable: 1,
            unavailable_hosts: alloc::vec![alloc::string::String::from("aspen3")],
            candidate_host: alloc::string::String::from("aspen1"),
        })
    );
}

#[test]
fn can_resume_rejects_degraded_hosts() {
    assert_eq!(super::can_resume(false), Ok(()));
    assert_eq!(super::can_resume(true), Err("machine_degraded"));
}
