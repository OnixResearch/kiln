//! Wave 1 offline/sandboxed negative selector-drift and invalid-contract fixture
//! tests for `derive-world-onixos-intent-recipes`.
//!
//! Purely offline: zero SSH, zero network, zero host mutations.

use std::collections::{BTreeMap, BTreeSet};

use kiln_onixos_pilot::intent_recipe::{
    HOST_INVENTORY_SNAPSHOT_SCHEMA, HostInventorySnapshot, HostRecord, HostSelector,
    HostTransformSpec, IntentRecipeError, ONIXOS_INTENT_RECIPE_SCHEMA, OnixosIntentRecipeV1,
    evaluate_fleet_intent_rebase,
};

fn tree_digest(label: &str) -> String {
    blake3::hash(label.as_bytes()).to_hex().to_string()
}

fn set_of(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn map_of(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn host_record(
    host: &str,
    arch: &str,
    role: &str,
    host_class: &str,
    tags: &[&str],
    attributes: &[(&str, &str)],
) -> HostRecord {
    HostRecord {
        host: host.to_owned(),
        arch: arch.to_owned(),
        role: role.to_owned(),
        host_class: host_class.to_owned(),
        backend: "mantle".to_owned(),
        tags: set_of(tags),
        attributes: map_of(attributes),
    }
}

fn valid_hardening_recipe(
    min_hosts: usize,
    max_hosts: Option<usize>,
) -> Result<OnixosIntentRecipeV1, String> {
    let selector = HostSelector {
        required_tags: set_of(&["fleet"]),
        excluded_tags: set_of(&["quarantined"]),
        arches: set_of(&["x86_64-linux"]),
        roles: set_of(&["builder"]),
        host_classes: set_of(&["aspen"]),
        backends: set_of(&["mantle"]),
    };
    let transform = HostTransformSpec {
        set_attributes: map_of(&[
            ("systemd.hardening", "strict"),
            ("mantle.sandbox", "enforced"),
        ]),
        remove_attributes: set_of(&["legacy.ssh_root"]),
        add_tags: set_of(&["hardened"]),
        remove_tags: set_of(&["unhardened"]),
    };
    let recipe = OnixosIntentRecipeV1::new(
        "fleet/systemd-hardening-wave1",
        selector,
        transform,
        min_hosts,
        true,
    )
    .map_err(|err| err.to_string())?;
    match max_hosts {
        Some(max) => recipe
            .with_expected_max_hosts(max)
            .map_err(|err| err.to_string()),
        None => Ok(recipe),
    }
}

// r[verify derive.onixos.intent_contract]
#[test]
fn invalid_contract_json_fixtures_reject_untyped_mutations_and_unknown_fields() {
    // 1. Untyped ad-hoc shell/SSH mutation field in recipe JSON MUST fail deserialization.
    let untyped_mutation_json = r#"{
        "schema_version": "onixos.intent-recipe.v1",
        "recipe_id": "fleet/illegal-ssh",
        "selector": { "required_tags": ["fleet"] },
        "transform": {
            "set_attributes": { "systemd.hardening": "strict" },
            "shell_command": "ssh root@aspen1 systemctl restart sshd"
        },
        "transform_digest": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "expected_min_hosts": 1,
        "fail_on_empty_match": true
    }"#;
    let parsed: Result<OnixosIntentRecipeV1, _> = serde_json::from_str(untyped_mutation_json);
    assert!(
        parsed.is_err(),
        "unknown/untyped transform field `shell_command` must be rejected"
    );

    // 2. Extra unknown field on inventory snapshot MUST fail deserialization.
    let untyped_inventory_json = r#"{
        "schema_version": "onixos.host-inventory.v1",
        "trunk_tree_id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "known_host_classes": ["aspen"],
        "hosts": [],
        "live_ssh_endpoint": "root@aspen1"
    }"#;
    let parsed_inv: Result<HostInventorySnapshot, _> = serde_json::from_str(untyped_inventory_json);
    assert!(
        parsed_inv.is_err(),
        "unknown field `live_ssh_endpoint` on inventory must be rejected"
    );
}

// r[verify derive.onixos.intent_contract]
#[test]
fn invalid_contract_variants_fail_closed_offline() -> Result<(), String> {
    let base_recipe = valid_hardening_recipe(1, Some(4))?;
    let valid_inventory = HostInventorySnapshot::new(
        tree_digest("trunk-valid"),
        vec![host_record(
            "aspen1",
            "x86_64-linux",
            "builder",
            "aspen",
            &["fleet"],
            &[],
        )],
    );

    // 1. Path traversal in `recipe_id` fails closed.
    let mut traversal_id = base_recipe.clone();
    traversal_id.recipe_id = "../etc/passwd".to_owned();
    assert!(matches!(
        evaluate_fleet_intent_rebase(&traversal_id, &valid_inventory),
        Err(IntentRecipeError::InvalidIdentifier {
            field: "recipe_id",
            ..
        })
    ));

    // 2. Empty transform fails closed.
    let mut empty_transform = base_recipe.clone();
    empty_transform.transform = HostTransformSpec::default();
    assert_eq!(
        evaluate_fleet_intent_rebase(&empty_transform, &valid_inventory),
        Err(IntentRecipeError::EmptyTransform)
    );

    // 3. Contradictory attribute mutation (same key in set and remove) fails closed.
    let mut conflicting_attr = base_recipe.clone();
    conflicting_attr
        .transform
        .remove_attributes
        .insert("systemd.hardening".to_owned());
    assert!(matches!(
        evaluate_fleet_intent_rebase(&conflicting_attr, &valid_inventory),
        Err(IntentRecipeError::MalformedTransform { .. })
    ));

    // 4. Contradictory tag mutation (same tag in add and remove) fails closed.
    let mut conflicting_tag = base_recipe.clone();
    conflicting_tag
        .transform
        .remove_tags
        .insert("hardened".to_owned());
    assert!(matches!(
        evaluate_fleet_intent_rebase(&conflicting_tag, &valid_inventory),
        Err(IntentRecipeError::MalformedTransform { .. })
    ));

    // 5. Control character / NUL byte in attribute value fails closed.
    let mut nul_attr = base_recipe.clone();
    nul_attr.transform.set_attributes.insert(
        "systemd.hardening".to_owned(),
        "strict\0injected".to_owned(),
    );
    assert!(matches!(
        evaluate_fleet_intent_rebase(&nul_attr, &valid_inventory),
        Err(IntentRecipeError::MalformedTransform { .. })
    ));

    // 6. Inverted host bounds (`expected_max_hosts < expected_min_hosts`) fail closed.
    let mut inverted_bounds = base_recipe.clone();
    inverted_bounds.expected_min_hosts = 4;
    inverted_bounds.expected_max_hosts = Some(2);
    assert_eq!(
        evaluate_fleet_intent_rebase(&inverted_bounds, &valid_inventory),
        Err(IntentRecipeError::InvalidHostBounds {
            expected_min: 4,
            expected_max: 2,
        })
    );

    // 7. Wrong inventory schema fails closed.
    let mut bad_inv_schema = valid_inventory.clone();
    bad_inv_schema.schema_version = "onixos.host-inventory.v99".to_owned();
    assert_eq!(
        evaluate_fleet_intent_rebase(&base_recipe, &bad_inv_schema),
        Err(IntentRecipeError::InvalidSchema {
            expected: HOST_INVENTORY_SNAPSHOT_SCHEMA,
            actual: "onixos.host-inventory.v99".to_owned(),
        })
    );

    // 8. Empty inventory or empty known_host_classes fail closed.
    let mut empty_hosts = valid_inventory.clone();
    empty_hosts.hosts.clear();
    assert_eq!(
        evaluate_fleet_intent_rebase(&base_recipe, &empty_hosts),
        Err(IntentRecipeError::EmptyInventory)
    );

    let mut empty_classes = valid_inventory.clone();
    empty_classes.known_host_classes.clear();
    assert_eq!(
        evaluate_fleet_intent_rebase(&base_recipe, &empty_classes),
        Err(IntentRecipeError::EmptyKnownHostClasses)
    );

    // 9. Wrong recipe schema fails closed.
    let mut bad_recipe_schema = base_recipe;
    bad_recipe_schema.schema_version = "onixos.intent-recipe.v0".to_owned();
    assert_eq!(
        evaluate_fleet_intent_rebase(&bad_recipe_schema, &valid_inventory),
        Err(IntentRecipeError::InvalidSchema {
            expected: ONIXOS_INTENT_RECIPE_SCHEMA,
            actual: "onixos.intent-recipe.v0".to_owned(),
        })
    );

    Ok(())
}

// r[verify derive.onixos.rebase_coverage]
// r[verify derive.onixos.per_host_cutoff]
#[test]
fn negative_selector_drift_fixtures_and_per_host_early_cutoff() -> Result<(), String> {
    let recipe = valid_hardening_recipe(2, Some(3))?;

    // Fixture 1: Tag drift (`quarantined` added to all fleet builders) -> 0 matches -> EmptySelectorMatch.
    let quarantined_inventory = HostInventorySnapshot::new(
        tree_digest("trunk-all-quarantined"),
        vec![
            host_record(
                "aspen1",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet", "quarantined"],
                &[],
            ),
            host_record(
                "aspen2",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet", "quarantined"],
                &[],
            ),
        ],
    );
    assert_eq!(
        evaluate_fleet_intent_rebase(&recipe, &quarantined_inventory),
        Err(IntentRecipeError::EmptySelectorMatch {
            recipe_id: "fleet/systemd-hardening-wave1".to_owned(),
        })
    );

    // Fixture 2: Selector under-match drift (only 1 of expected_min_hosts=2 matches).
    let under_min_inventory = HostInventorySnapshot::new(
        tree_digest("trunk-under-min"),
        vec![
            host_record(
                "aspen1",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet"],
                &[],
            ),
            host_record(
                "aspen2",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet", "quarantined"],
                &[],
            ),
        ],
    );
    assert_eq!(
        evaluate_fleet_intent_rebase(&recipe, &under_min_inventory),
        Err(IntentRecipeError::SelectorDriftUnderMinHosts {
            recipe_id: "fleet/systemd-hardening-wave1".to_owned(),
            matched: 1,
            expected_min: 2,
        })
    );

    // Fixture 3: Blast-radius selector drift (4 hosts match > expected_max_hosts=3).
    let over_max_inventory = HostInventorySnapshot::new(
        tree_digest("trunk-over-max"),
        vec![
            host_record(
                "aspen1",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet"],
                &[],
            ),
            host_record(
                "aspen2",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet"],
                &[],
            ),
            host_record(
                "aspen3",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet"],
                &[],
            ),
            host_record(
                "aspen4",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet"],
                &[],
            ),
        ],
    );
    assert_eq!(
        evaluate_fleet_intent_rebase(&recipe, &over_max_inventory),
        Err(IntentRecipeError::SelectorDriftOverMaxHosts {
            recipe_id: "fleet/systemd-hardening-wave1".to_owned(),
            matched: 4,
            expected_max: 3,
        })
    );

    // Fixture 4: Positive rebase coverage + per-host BLAKE3 early cutoff:
    // 3 matching hosts (aspen1, aspen2 already hardened; newly added aspen4 unhardened) + 1 skipped host.
    let rebase_inventory = HostInventorySnapshot::new(
        tree_digest("trunk-with-new-aspen4"),
        vec![
            host_record(
                "aspen1",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet", "hardened"],
                &[
                    ("systemd.hardening", "strict"),
                    ("mantle.sandbox", "enforced"),
                ],
            ),
            host_record(
                "aspen2",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet", "hardened"],
                &[
                    ("systemd.hardening", "strict"),
                    ("mantle.sandbox", "enforced"),
                ],
            ),
            host_record(
                "aspen4",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet", "unhardened"],
                &[
                    ("systemd.hardening", "baseline"),
                    ("legacy.ssh_root", "enabled"),
                ],
            ),
            host_record(
                "spark-a0a0",
                "aarch64-linux",
                "gpu-worker",
                "spark",
                &["fleet"],
                &[("systemd.hardening", "baseline")],
            ),
        ],
    );

    let plan =
        evaluate_fleet_intent_rebase(&recipe, &rebase_inventory).map_err(|err| err.to_string())?;
    assert_eq!(plan.matched_hosts, vec!["aspen1", "aspen2", "aspen4"]);
    assert_eq!(plan.skipped_hosts, vec!["spark-a0a0"]);
    // Only newly added `aspen4` changed; the other 3 hosts hit per-host early cutoff!
    assert_eq!(plan.mutated_hosts(), vec!["aspen4"]);

    let aspen4 = plan
        .outcome_for("aspen4")
        .ok_or_else(|| "missing outcome for aspen4".to_owned())?;
    assert!(aspen4.matched && aspen4.mutated);
    assert_ne!(aspen4.before_closure_digest, aspen4.after_closure_digest);
    assert!(
        !aspen4
            .resulting_host
            .attributes
            .contains_key("legacy.ssh_root")
    );
    assert!(!aspen4.resulting_host.tags.contains("unhardened"));
    assert!(aspen4.resulting_host.tags.contains("hardened"));

    for unchanged in ["aspen1", "aspen2", "spark-a0a0"] {
        let outcome = plan
            .outcome_for(unchanged)
            .ok_or_else(|| format!("missing outcome for {unchanged}"))?;
        assert!(!outcome.mutated);
        assert_eq!(outcome.before_closure_digest, outcome.after_closure_digest);
    }

    Ok(())
}
