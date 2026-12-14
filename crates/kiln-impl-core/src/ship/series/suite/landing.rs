//! Bottom-up gate and retained publication tests for ordered stacks.

use alloc::string::ToString;

fn refused(code: &str) -> super::super::LayerState {
    super::super::LayerState::Refused {
        code: code.to_string(),
    }
}

fn unknown(code: &str) -> super::super::LayerState {
    super::super::LayerState::Unknown {
        code: code.to_string(),
    }
}

fn gate(layer: u32, code: &str, is_blocked: bool) -> super::super::LayerGate {
    let code = code.to_string();
    if is_blocked {
        super::super::LayerGate::Blocked { layer, code }
    } else {
        super::super::LayerGate::Unknown { layer, code }
    }
}

fn blocked(layer: u32, code: &str) -> super::super::LayerGate {
    gate(layer, code, true)
}

fn waiting(layer: u32, code: &str) -> super::super::LayerGate {
    gate(layer, code, false)
}

type GateCase = (
    alloc::vec::Vec<super::super::LayerState>,
    alloc::vec::Vec<super::super::LayerGate>,
);

fn ready() -> super::super::LayerState {
    super::super::LayerState::Ready
}

fn integrated() -> super::super::LayerState {
    super::super::LayerState::Integrated
}

fn may_land() -> super::super::LayerGate {
    super::super::LayerGate::MayLand
}

fn gate_cases() -> [GateCase; 7] {
    [
        (
            alloc::vec![ready(), ready()],
            alloc::vec![may_land(), may_land()],
        ),
        (
            alloc::vec![refused("github_landing_check_failed"), ready(), ready()],
            alloc::vec![
                blocked(1, "github_landing_check_failed"),
                blocked(1, "github_landing_check_failed"),
                blocked(1, "github_landing_check_failed"),
            ],
        ),
        (
            alloc::vec![unknown("github_landing_pagination"), ready()],
            alloc::vec![
                waiting(1, "github_landing_pagination"),
                waiting(1, "github_landing_pagination"),
            ],
        ),
        (
            alloc::vec![ready(), refused("github_landing_approvals"), ready()],
            alloc::vec![
                may_land(),
                blocked(2, "github_landing_approvals"),
                blocked(2, "github_landing_approvals"),
            ],
        ),
        (
            alloc::vec![integrated(), ready()],
            alloc::vec![super::super::LayerGate::Integrated, may_land()],
        ),
        (
            alloc::vec![ready(), integrated()],
            alloc::vec![may_land(), waiting(2, super::super::OUT_OF_ORDER)],
        ),
        (
            alloc::vec![refused("github_stack_layer_head_changed"), integrated()],
            alloc::vec![
                blocked(1, "github_stack_layer_head_changed"),
                blocked(1, "github_stack_layer_head_changed"),
            ],
        ),
    ]
}

// r[verify kiln.implementation.stack.gate] r[verify kiln.implementation.stack.gate.scenario.lower]
#[test]
fn lower_layers_gate_higher_layers_from_the_bottom() {
    for (states, expected) in gate_cases() {
        assert_eq!(
            super::super::stack_gate(&states),
            Ok(expected),
            "{states:?}"
        );
    }
    for states in [
        alloc::vec![super::super::LayerState::Ready],
        alloc::vec![super::super::LayerState::Ready; super::super::MAX_STACK_LAYERS + 1],
        alloc::vec![super::super::LayerState::Ready, refused("")],
        alloc::vec![
            super::super::LayerState::Ready,
            unknown(&"x".repeat(super::super::MAX_STATE_CODE_BYTES + 1)),
        ],
    ] {
        assert!(super::super::stack_gate(&states).is_err(), "{states:?}");
    }
}

// r[verify kiln.implementation.stack]
#[test]
fn retained_publication_binds_one_pull_request_per_layer() {
    let fixture = super::fixtures::Fixture::new();
    assert!(super::super::admit_stack_publication(&fixture.plan, &fixture.publication()).is_ok());
    type Change = fn(&mut super::super::StackPublication);
    let changes: [(&str, Change); 6] = [
        ("schema", |publication| {
            publication.schema = "kiln.other.v1".to_string();
        }),
        ("other plan", |publication| {
            publication.stack = super::fixtures::content('5');
        }),
        ("missing pull request", |publication| {
            publication.pull_requests.pop();
        }),
        ("duplicate pull request", |publication| {
            publication.pull_requests = alloc::vec![
                super::fixtures::github("pull_request", 101),
                super::fixtures::github("pull_request", 101),
            ];
        }),
        ("other repository", |publication| {
            if let Some(pull) = publication.pull_requests.first_mut() {
                *pull = crate::types::ExternalRef::new("github", "pull_request", "other/kiln#1")
                    .unwrap_or_else(|_| unreachable!());
            }
        }),
        ("stack kind", |publication| {
            publication.provider_stack = super::fixtures::github("pull_request", 42);
        }),
    ];
    for (name, change) in changes {
        let mut publication = fixture.publication();
        change(&mut publication);
        assert!(
            super::super::admit_stack_publication(&fixture.plan, &publication).is_err(),
            "{name} admitted"
        );
    }
}
