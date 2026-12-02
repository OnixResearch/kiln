//! Revocation propagation, expiry, and deterministic BLAKE3 identity tests.

use alloc::string::ToString;

fn assert_expiry_and_chain_order(
    root: &crate::guard::leases::AttemptAuthorityBinding,
    child: &crate::guard::leases::AttemptAuthorityBinding,
    grandchild: &crate::guard::leases::AttemptAuthorityBinding,
) {
    let mut root_expired = super::harness::World::new();
    root_expired.now_s = super::harness::ROOT_NOT_AFTER;
    assert_eq!(
        crate::guard::leases::check_current(
            child,
            core::slice::from_ref(root),
            &root_expired.current()
        ),
        Err(crate::guard::leases::LineageRefusal::OutlivesParent)
    );
    assert!(grandchild.ceiling.not_after_s <= child.ceiling.not_after_s);
    assert!(child.ceiling.not_after_s <= root.ceiling.not_after_s);
    assert_eq!(
        crate::guard::leases::check_current(
            grandchild,
            core::slice::from_ref(child),
            &super::harness::World::new().current()
        ),
        Err(crate::guard::leases::LineageRefusal::ForeignLineage),
        "a chain without its root does not prove lineage"
    );
    assert_eq!(
        crate::guard::leases::check_current(
            grandchild,
            &[child.clone(), root.clone()],
            &super::harness::World::new().current()
        ),
        Err(crate::guard::leases::LineageRefusal::ForeignLineage),
        "ancestors must be root first"
    );
}

#[test]
// r[verify kiln.attempt.grant_lineage.currentness] r[verify kiln.attempt.grant_lineage.currentness.scenario.propagate]
fn revocation_and_expiry_propagate_to_every_descendant() {
    let grand_case = super::harness::Case::from_child();
    let root = grand_case
        .ancestors
        .first()
        .cloned()
        .unwrap_or_else(|| unreachable!());
    let child = grand_case.parent.clone();
    let grandchild = super::harness::issue(&grand_case, 3);
    let chain = [root.clone(), child.clone()];
    let check = |world: &super::harness::World| {
        crate::guard::leases::check_current(&grandchild, &chain, &world.current())
    };
    assert_eq!(check(&super::harness::World::new()), Ok(()));

    for revoked in [
        super::harness::proof_ref(1),
        super::harness::proof_ref(2),
        super::harness::proof_ref(3),
    ] {
        let mut world = super::harness::World::new();
        world.revoked.insert(revoked);
        assert_eq!(
            check(&world),
            Err(crate::guard::leases::LineageRefusal::StaleGeneration),
            "{revoked:?}"
        );
    }
    let mut unrelated = super::harness::World::new();
    unrelated.revoked.insert(super::harness::proof_ref(9));
    unrelated.revocation_generation = super::harness::REVOCATION + 1;
    assert_eq!(
        check(&unrelated),
        Ok(()),
        "a newer view without this lineage keeps it"
    );

    let mut grandchild_expired = super::harness::World::new();
    grandchild_expired.now_s = grandchild.ceiling.not_after_s;
    assert_eq!(
        check(&grandchild_expired),
        Err(crate::guard::leases::LineageRefusal::OutlivesParent)
    );
    let mut replaced = super::harness::World::new();
    replaced.attempt.fence = 8;
    assert_eq!(
        check(&replaced),
        Err(crate::guard::leases::LineageRefusal::StaleGeneration)
    );
    assert_expiry_and_chain_order(&root, &child, &grandchild);
}

#[test]
// r[verify kiln.attempt.grant_lineage.identity] r[verify kiln.attempt.grant_lineage.identity.scenario.deterministic]
fn identities_are_deterministic_blake3_over_every_field() {
    let case = super::harness::Case::from_root();
    let first = case.run().unwrap_or_else(|_| unreachable!());
    let again = case.run().unwrap_or_else(|_| unreachable!());
    assert_eq!(first, again);
    assert_eq!(first.validate(), Ok(()));
    let binding = first
        .clone()
        .issue(super::harness::proof_ref(2))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        binding,
        again
            .issue(super::harness::proof_ref(2))
            .unwrap_or_else(|_| unreachable!())
    );
    assert_eq!(binding.identity.as_str().len(), 64);
    assert_ne!(binding.identity, first.intent);
    assert_eq!(
        first.binding_identity(&super::harness::proof_ref(2)),
        Ok(binding.identity.clone())
    );
    assert!(
        first.clone().issue(super::harness::proof_ref(0)).is_err(),
        "a proof reference is required"
    );

    let other_ref = first
        .clone()
        .issue(super::harness::proof_ref(3))
        .unwrap_or_else(|_| unreachable!());
    assert_ne!(other_ref.identity, binding.identity);
    assert_eq!(other_ref.lineage(), binding.lineage());

    type Vary = fn(&mut super::harness::Case);
    let variations: [(&str, Vary); 6] = [
        ("holder", |c| {
            c.request.holder = super::harness::HELPER.to_string();
        }),
        ("incarnation", |c| {
            c.request.incarnation = Some(super::harness::id('8'));
        }),
        ("no incarnation", |c| c.request.incarnation = None),
        ("lifetime", |c| c.request.terms.not_after_s -= 1),
        ("revocation generation", |c| {
            c.world.revocation_generation += 1;
        }),
        ("shared budget", |c| {
            c.request.budget = super::harness::root_budget();
            c.budget = Some(super::harness::root_budget());
        }),
    ];
    let mut intents = alloc::collections::BTreeSet::from([first.intent.clone()]);
    for (name, vary) in variations {
        let mut varied = super::harness::Case::from_root();
        vary(&mut varied);
        let grant = varied.run().unwrap_or_else(|_| unreachable!());
        assert!(intents.insert(grant.intent), "{name} changes the intent");
    }
}

#[test]
// r[verify kiln.attempt.grant_lineage.identity]
fn binding_wire_format_excludes_tokens_and_rejects_tampering() {
    let first = super::harness::Case::from_root()
        .run()
        .unwrap_or_else(|_| unreachable!());
    let binding = first
        .clone()
        .issue(super::harness::proof_ref(2))
        .unwrap_or_else(|_| unreachable!());

    let mut tampered = binding.clone();
    tampered.holder = super::harness::HELPER.to_string();
    assert!(tampered.validate().is_err());
    let mut tampered_ceiling = binding.clone();
    tampered_ceiling.ceiling.not_after_s += 1;
    assert!(tampered_ceiling.validate().is_err());
    let mut tampered_intent = first;
    tampered_intent.depth = 2;
    assert!(tampered_intent.validate().is_err());

    let json = serde_json::to_value(&binding).unwrap_or_else(|_| unreachable!());
    let restored: crate::guard::leases::AttemptAuthorityBinding =
        serde_json::from_value(json.clone()).unwrap_or_else(|_| unreachable!());
    assert_eq!(restored, binding);
    assert_eq!(restored.validate(), Ok(()));
    let keys: alloc::collections::BTreeSet<&str> = json
        .as_object()
        .map(|object| object.keys().map(alloc::string::String::as_str).collect())
        .unwrap_or_default();
    assert_eq!(
        keys,
        alloc::collections::BTreeSet::from([
            "schema",
            "ceiling",
            "root_policy_ref",
            "grant_ref",
            "holder",
            "incarnation",
            "campaign_revision",
            "work",
            "work_version",
            "attempt",
            "fence",
            "budget",
            "parent",
            "depth",
            "revocation_generation",
            "identity",
        ]),
        "the binding carries proof references, never token bytes"
    );
    let mut extra = json;
    if let Some(object) = extra.as_object_mut() {
        object.insert("token".to_string(), serde_json::Value::from("eyJ..."));
    }
    assert!(
        serde_json::from_value::<crate::guard::leases::AttemptAuthorityBinding>(extra).is_err()
    );
}
