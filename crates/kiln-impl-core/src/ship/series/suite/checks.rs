//! Route, layer verification and stack plan admission tests.

use alloc::string::ToString;

// r[verify kiln.implementation.stack.scenario.route]
#[test]
fn routes_default_to_one_pull_request_and_refuse_origin() {
    assert_eq!(
        super::super::PublicationRoute::default(),
        super::super::PublicationRoute::PullRequest
    );
    for supported in [false, true] {
        assert_eq!(
            super::super::resolve_route(super::super::PublicationRoute::PullRequest, supported),
            Ok(super::super::PublicationRoute::PullRequest)
        );
    }
    assert_eq!(
        super::super::resolve_route(super::super::PublicationRoute::GithubStack, true),
        Ok(super::super::PublicationRoute::GithubStack)
    );
    assert_eq!(
        super::super::resolve_route(super::super::PublicationRoute::GithubStack, false),
        Ok(super::super::PublicationRoute::PullRequest)
    );
    for supported in [false, true] {
        assert_eq!(
            super::super::resolve_route(super::super::PublicationRoute::OriginStack, supported)
                .map_err(|error| error.code),
            Err("implementation_stack_destination_unsupported".to_string())
        );
    }
}

// r[verify kiln.implementation.stack]
#[test]
fn layer_verification_binds_one_exact_lower_layer_under_the_ci_rules() {
    let fixture = super::fixtures::Fixture::new();
    let lower = fixture
        .lower
        .first()
        .cloned()
        .unwrap_or_else(|| unreachable!());
    let admit = |layer: &super::super::LayerVerification| {
        super::super::admit_layer_verification(
            &fixture.work,
            &fixture.attempt,
            &fixture.handoff,
            layer,
        )
    };
    let identity = admit(&lower).unwrap_or_else(|_| unreachable!());
    type Change = fn(&mut super::super::LayerVerification);
    let changes: [(&str, Change); 10] = [
        ("schema", |layer| layer.schema = "kiln.other.v1".to_string()),
        ("top position", |layer| {
            layer.position = super::super::MAX_STACK_LAYERS as u32;
        }),
        ("zero position", |layer| layer.position = 0),
        ("top candidate", |layer| {
            layer.candidate = super::fixtures::commit(super::fixtures::TOP);
        }),
        ("own parent", |layer| {
            layer.parent = super::fixtures::commit(super::fixtures::LOWER);
        }),
        ("profile", |layer| {
            layer.verification_profile = super::fixtures::content('7');
        }),
        ("fence", |layer| layer.fence = 5),
        ("failed run", |layer| layer.run.success = false),
        ("other revision", |layer| {
            layer.run.revision = super::fixtures::TOP.to_string().repeat(40);
        }),
        ("failing check", |layer| {
            if let Some(check) = layer.run.checks.first_mut() {
                check.outcome = "fail".to_string();
            }
        }),
    ];
    for (name, change) in changes {
        let mut changed = lower.clone();
        change(&mut changed);
        assert!(admit(&changed).is_err(), "{name} admitted");
    }
    let mut renamed = lower;
    renamed.run.run_id = "run-again".to_string();
    assert_ne!(admit(&renamed).ok(), Some(identity), "the run is bound");
}

type FixtureChange = fn(&mut super::fixtures::Fixture);

fn plan_rejection_cases() -> [(&'static str, FixtureChange); 16] {
    [
        ("swapped positions", |f| f.plan.layers.swap(0, 1)),
        ("skipped position", |f| {
            if let Some(top) = f.plan.layers.last_mut() {
                top.position = 3;
            }
        }),
        ("broken parent", |f| {
            if let Some(top) = f.plan.layers.last_mut() {
                top.parent = super::fixtures::commit(super::fixtures::BASE);
            }
        }),
        ("bottom off base", |f| {
            if let Some(bottom) = f.plan.layers.first_mut() {
                bottom.parent = super::fixtures::commit('2');
            }
        }),
        ("broken branch chain", |f| {
            if let Some(top) = f.plan.layers.last_mut() {
                top.base_branch = "main".to_string();
            }
        }),
        ("foreign branch", |f| {
            if let Some(bottom) = f.plan.layers.first_mut() {
                bottom.branch = "kiln/stack-other-1".to_string();
            }
        }),
        ("top not verified candidate", |f| {
            if let Some(top) = f.plan.layers.last_mut() {
                top.candidate = super::fixtures::commit('e');
            }
        }),
        ("lower verification identity", |f| {
            if let Some(bottom) = f.plan.layers.first_mut() {
                bottom.verification = super::fixtures::content('5');
            }
        }),
        ("missing layer verification", |f| f.lower.clear()),
        ("lower evidence for other tree", |f| {
            if let Some(evidence) = f.lower.first_mut() {
                evidence.tree = super::fixtures::tree('6');
            }
        }),
        ("single layer", |f| {
            f.plan.layers.truncate(1);
            f.lower.clear();
        }),
        ("empty title", |f| {
            if let Some(top) = f.plan.layers.last_mut() {
                top.title.clear();
            }
        }),
        ("not verified", |f| {
            f.attempt.phase = crate::AttemptPhase::Verifying;
        }),
        ("other fence", |f| f.plan.fence = 5),
        ("unsupported policy", |f| {
            f.work.terminal_policy = crate::TerminalPolicy::VerifiedOrAlreadySatisfied;
        }),
        ("other trunk", |f| {
            f.plan.trunk_branch = alloc::string::String::new();
        }),
    ]
}

// r[verify kiln.implementation.stack.scenario.plan]
#[test]
fn stack_plan_binds_every_layer_exactly() {
    let fixture = super::fixtures::Fixture::new();
    let identity = fixture
        .admit()
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(
        identity,
        super::super::stack_identity(&fixture.plan).unwrap_or_else(|_| unreachable!())
    );
    for (name, change) in plan_rejection_cases() {
        let mut changed = super::fixtures::Fixture::new();
        change(&mut changed);
        assert!(changed.admit().is_err(), "{name} admitted");
    }
    let mut seventeen = super::fixtures::Fixture::new();
    let bottom = seventeen
        .plan
        .layers
        .first()
        .cloned()
        .unwrap_or_else(|| unreachable!());
    while seventeen.plan.layers.len() <= super::super::MAX_STACK_LAYERS {
        seventeen.plan.layers.insert(0, bottom.clone());
    }
    assert_eq!(
        super::fixtures::code(seventeen.admit()),
        Some("implementation_stack_binding".to_string())
    );
}
