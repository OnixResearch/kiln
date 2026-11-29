use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec;

use super::{
    CordonState, DEFAULT_CPU_SHED_PCT, DEFAULT_DRAIN_TIMEOUT_MS, DEFAULT_MEMORY_SHED_PCT,
    DisruptionBudgetViolation, FleetDisruptionBudget, MachineTaint, SchedulingMatch, TaintEffect,
    TolerationOperator, WorkToleration, admit_disruption, can_uncordon, evaluate_machine_placement,
    should_evict_running_attempt, synthesize_pressure_taints,
};

fn taint(key: &str, value: &str, effect: TaintEffect) -> MachineTaint {
    MachineTaint {
        key: String::from(key),
        value: String::from(value),
        effect,
    }
}

fn toleration(
    key: &str,
    operator: TolerationOperator,
    value: Option<&str>,
    effect: Option<TaintEffect>,
) -> WorkToleration {
    WorkToleration {
        key: String::from(key),
        operator,
        value: value.map(String::from),
        effect,
    }
}

#[test]
fn constants_match_named_defaults() {
    assert_eq!(DEFAULT_CPU_SHED_PCT, 90);
    assert_eq!(DEFAULT_MEMORY_SHED_PCT, 90);
    assert_eq!(DEFAULT_DRAIN_TIMEOUT_MS, 300_000);
}

// r[verify kiln.fleet.cordon.skip]
#[test]
fn cordoned_machine_is_rejected_even_without_taints() {
    let cordon = CordonState::Cordoned {
        reason: String::from("rolling-deploy"),
        since_ms: 1_000,
        drain_deadline_ms: 1_000 + DEFAULT_DRAIN_TIMEOUT_MS,
    };
    let result = evaluate_machine_placement(&cordon, &[], &[]);
    assert_eq!(
        result,
        SchedulingMatch::RejectHard {
            reason: String::from("machine_cordoned"),
        }
    );
}

// r[verify kiln.fleet.taints.reject]
#[test]
fn untolerated_no_schedule_taint_rejects_placement() {
    let taints = [taint("hardware", "tenstorrent", TaintEffect::NoSchedule)];
    let result = evaluate_machine_placement(&CordonState::Active, &taints, &[]);
    assert_eq!(
        result,
        SchedulingMatch::RejectHard {
            reason: String::from("untolerated_taint:hardware=tenstorrent"),
        }
    );
}

#[test]
fn equal_toleration_admits_matching_taint_and_rejects_mismatch() {
    let taints = [taint("hardware", "tenstorrent", TaintEffect::NoSchedule)];
    let matching = [toleration(
        "hardware",
        TolerationOperator::Equal,
        Some("tenstorrent"),
        Some(TaintEffect::NoSchedule),
    )];
    assert_eq!(
        evaluate_machine_placement(&CordonState::Active, &taints, &matching),
        SchedulingMatch::Admit
    );

    let wrong_value = [toleration(
        "hardware",
        TolerationOperator::Equal,
        Some("nvidia"),
        Some(TaintEffect::NoSchedule),
    )];
    assert_eq!(
        evaluate_machine_placement(&CordonState::Active, &taints, &wrong_value),
        SchedulingMatch::RejectHard {
            reason: String::from("untolerated_taint:hardware=tenstorrent"),
        }
    );

    let wrong_effect = [toleration(
        "hardware",
        TolerationOperator::Equal,
        Some("tenstorrent"),
        Some(TaintEffect::PreferNoSchedule),
    )];
    assert_eq!(
        evaluate_machine_placement(&CordonState::Active, &taints, &wrong_effect),
        SchedulingMatch::RejectHard {
            reason: String::from("untolerated_taint:hardware=tenstorrent"),
        }
    );
}

#[test]
fn exists_toleration_admits_any_value_when_effect_matches_or_is_none() {
    let taints = [
        taint("hardware", "tenstorrent", TaintEffect::NoSchedule),
        taint("pressure", "cpu", TaintEffect::PreferNoSchedule),
    ];

    let scoped_exists = [toleration(
        "hardware",
        TolerationOperator::Exists,
        None,
        Some(TaintEffect::NoSchedule),
    )];
    assert_eq!(
        evaluate_machine_placement(&CordonState::Active, &taints, &scoped_exists),
        SchedulingMatch::DeferSoft {
            taint_key: String::from("pressure"),
        }
    );

    let wildcard_exists = [toleration("", TolerationOperator::Exists, None, None)];
    assert_eq!(
        evaluate_machine_placement(&CordonState::Active, &taints, &wildcard_exists),
        SchedulingMatch::Admit
    );
}

#[test]
fn prefer_no_schedule_defers_soft_only_when_no_hard_taints_block() {
    let soft_only = [taint("pressure", "cpu", TaintEffect::PreferNoSchedule)];
    assert_eq!(
        evaluate_machine_placement(&CordonState::Active, &soft_only, &[]),
        SchedulingMatch::DeferSoft {
            taint_key: String::from("pressure"),
        }
    );

    let soft_and_hard = [
        taint("pressure", "cpu", TaintEffect::PreferNoSchedule),
        taint("hardware", "gpu", TaintEffect::NoSchedule),
    ];
    assert_eq!(
        evaluate_machine_placement(&CordonState::Active, &soft_and_hard, &[]),
        SchedulingMatch::RejectHard {
            reason: String::from("untolerated_taint:hardware=gpu"),
        }
    );
}

#[test]
fn no_execute_taint_evicts_untolerated_running_attempts() {
    let taints = [
        taint("hardware", "tenstorrent", TaintEffect::NoSchedule),
        taint("maintenance", "reboot", TaintEffect::NoExecute),
    ];
    assert_eq!(
        should_evict_running_attempt(&taints, &[]),
        Some(String::from("maintenance"))
    );

    let wrong_effect = [toleration(
        "maintenance",
        TolerationOperator::Exists,
        None,
        Some(TaintEffect::NoSchedule),
    )];
    assert_eq!(
        should_evict_running_attempt(&taints, &wrong_effect),
        Some(String::from("maintenance"))
    );

    let tolerated = [toleration(
        "maintenance",
        TolerationOperator::Equal,
        Some("reboot"),
        Some(TaintEffect::NoExecute),
    )];
    assert_eq!(should_evict_running_attempt(&taints, &tolerated), None);
}

#[test]
fn synthesize_pressure_taints_respects_thresholds_and_none() {
    assert_eq!(
        synthesize_pressure_taints(None, None, DEFAULT_CPU_SHED_PCT, DEFAULT_MEMORY_SHED_PCT),
        vec![]
    );
    assert_eq!(
        synthesize_pressure_taints(
            Some(89),
            Some(89),
            DEFAULT_CPU_SHED_PCT,
            DEFAULT_MEMORY_SHED_PCT
        ),
        vec![]
    );
    assert_eq!(
        synthesize_pressure_taints(
            Some(90),
            Some(95),
            DEFAULT_CPU_SHED_PCT,
            DEFAULT_MEMORY_SHED_PCT
        ),
        vec![
            taint("pressure", "memory", TaintEffect::NoSchedule),
            taint("pressure", "cpu", TaintEffect::PreferNoSchedule),
        ]
    );
}

// r[verify kiln.fleet.fdb.reject]
#[test]
fn admit_disruption_accepts_within_budget_rejects_breach_and_is_idempotent() {
    let budgets = [FleetDisruptionBudget {
        name: String::from("aspen-agents"),
        hosts: vec![String::from("aspen1"), String::from("aspen3")],
        max_unavailable: 1,
    }];

    let empty = BTreeSet::new();
    assert_eq!(admit_disruption(&budgets, &empty, "aspen3"), Ok(()));

    let mut one_down = BTreeSet::new();
    one_down.insert(String::from("aspen3"));

    // Idempotent for a host that is already unavailable.
    assert_eq!(admit_disruption(&budgets, &one_down, "aspen3"), Ok(()));

    // Unrelated host outside budget is admitted.
    assert_eq!(
        admit_disruption(&budgets, &one_down, "britton-desktop"),
        Ok(())
    );

    // Second host in the same max_unavailable=1 group is rejected.
    assert_eq!(
        admit_disruption(&budgets, &one_down, "aspen1"),
        Err(DisruptionBudgetViolation {
            budget: String::from("aspen-agents"),
            max_unavailable: 1,
            unavailable_hosts: vec![String::from("aspen3")],
            candidate_host: String::from("aspen1"),
        })
    );
}

#[test]
fn can_uncordon_rejects_degraded_hosts() {
    assert_eq!(can_uncordon(false), Ok(()));
    assert_eq!(can_uncordon(true), Err("machine_degraded"));
}
