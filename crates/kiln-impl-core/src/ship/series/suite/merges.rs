//! Prefix integration tests for ordered stacks.

use alloc::string::ToString;

fn landed_layer(
    position: u32,
    candidate: char,
    tree_id: char,
    first_parent: crate::types::ExternalRef,
    commit_id: char,
) -> super::super::StackLayerIntegration {
    super::super::StackLayerIntegration {
        position,
        pull_request: super::fixtures::github("pull_request", 100 + u64::from(position)),
        candidate: super::fixtures::commit(candidate),
        merge_commit: super::fixtures::commit(commit_id),
        mapping: crate::IntegrationMapping {
            expected_base: first_parent,
            candidate_tree: super::fixtures::tree(tree_id),
            landed_tree: super::fixtures::tree(tree_id),
        },
    }
}

fn layer_row(
    position: u32,
    candidate: char,
    tree_id: char,
    parent: char,
    commit_id: char,
) -> super::super::StackLayerIntegration {
    landed_layer(
        position,
        candidate,
        tree_id,
        super::fixtures::commit(parent),
        commit_id,
    )
}

fn integration_refusals(
    bottom: &super::super::StackLayerIntegration,
    top: &super::super::StackLayerIntegration,
) -> [(
    &'static str,
    alloc::vec::Vec<super::super::StackLayerIntegration>,
); 8] {
    let base = super::fixtures::BASE;
    let lower = super::fixtures::LOWER;
    let lower_tree = super::fixtures::LOWER_TREE;
    let top_id = super::fixtures::TOP;
    let top_tree = super::fixtures::TOP_TREE;
    [
        (
            "top only",
            alloc::vec![layer_row(1, top_id, top_tree, base, '4')],
        ),
        (
            "top on lower candidate",
            alloc::vec![bottom.clone(), layer_row(2, top_id, top_tree, lower, '4')],
        ),
        (
            "rewritten top head",
            alloc::vec![bottom.clone(), layer_row(2, 'e', top_tree, '3', '4')],
        ),
        (
            "other landed tree",
            alloc::vec![bottom.clone(), layer_row(2, top_id, '6', '3', '4')],
        ),
        (
            "bottom off base",
            alloc::vec![layer_row(1, lower, lower_tree, '2', '3'), top.clone()],
        ),
        (
            "merge is candidate",
            alloc::vec![layer_row(1, lower, lower_tree, base, lower)],
        ),
        (
            "extra layer",
            alloc::vec![
                bottom.clone(),
                top.clone(),
                layer_row(3, 'e', 'f', '4', '5')
            ],
        ),
        ("no layers", alloc::vec::Vec::new()),
    ]
}

// r[verify kiln.implementation.stack.gate.scenario.integration]
#[test]
fn integration_admits_only_an_exact_bottom_prefix() {
    let fixture = super::fixtures::Fixture::new();
    let publication = fixture.publication();
    let integration = |layers: alloc::vec::Vec<super::super::StackLayerIntegration>| {
        super::super::StackIntegration {
            schema: super::super::STACK_INTEGRATION_SCHEMA.to_string(),
            stack: publication.stack.clone(),
            layers,
        }
    };
    let bottom = landed_layer(
        1,
        super::fixtures::LOWER,
        super::fixtures::LOWER_TREE,
        super::fixtures::commit(super::fixtures::BASE),
        '3',
    );
    let top = landed_layer(
        2,
        super::fixtures::TOP,
        super::fixtures::TOP_TREE,
        super::fixtures::commit('3'),
        '4',
    );
    let prefix = super::super::admit_stack_integration(
        &fixture.plan,
        &publication,
        &integration(alloc::vec![bottom.clone()]),
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!((prefix.integrated_layers, prefix.complete), (1, false));
    let whole = super::super::admit_stack_integration(
        &fixture.plan,
        &publication,
        &integration(alloc::vec![bottom.clone(), top.clone()]),
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!((whole.integrated_layers, whole.complete), (2, true));
    assert_ne!(prefix.identity, whole.identity);
    for (name, layers) in integration_refusals(&bottom, &top) {
        assert!(
            super::super::admit_stack_integration(
                &fixture.plan,
                &publication,
                &integration(layers)
            )
            .is_err(),
            "{name} admitted"
        );
    }
    let mut foreign = top;
    foreign.pull_request = super::fixtures::github("pull_request", 7);
    assert!(
        super::super::admit_stack_integration(
            &fixture.plan,
            &publication,
            &integration(alloc::vec![bottom, foreign]),
        )
        .is_err()
    );
}
