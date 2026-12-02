mod items;
mod quota;
mod receipt;

pub struct SeedState {
    pub work_verified: kiln_core::implementation::ImplementationWork,
    pub work_verified_id: kiln_core::types::ContentId,
    pub attempt1_id: kiln_core::types::ContentId,
    pub fence1: u64,
    pub cand_ref: kiln_core::types::ExternalRef,
    pub attempt2_id: kiln_core::types::ContentId,
    pub work_old_id: kiln_core::types::ContentId,
    pub work_plan_id: kiln_core::types::ContentId,
    pub plan_v1_id: kiln_core::types::ContentId,
    pub policy_id: kiln_core::types::ContentId,
    pub root_a_id: kiln_core::types::ContentId,
    pub child_a_id: kiln_core::types::ContentId,
}

pub fn content_hash(ch: &str) -> Result<kiln_core::types::ContentId, Box<dyn std::error::Error>> {
    kiln_core::types::ContentId::from_blake3_hex(ch.repeat(64))
        .map_err(|error| std::io::Error::other(format!("{error:?}")).into())
}

pub fn external_ref(
    provider: &str,
    kind: &str,
    id: &str,
) -> Result<kiln_core::types::ExternalRef, Box<dyn std::error::Error>> {
    kiln_core::types::ExternalRef::new(provider, kind, id)
        .map_err(|error| std::io::Error::other(format!("{error:?}")).into())
}

pub fn populate_store(db_path: &std::path::Path) -> Result<SeedState, Box<dyn std::error::Error>> {
    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from([
            "onix/kiln".to_owned(),
            "onix/adm".to_owned(),
        ]),
        actors: std::collections::BTreeSet::from(["local:operator".to_owned()]),
    };
    let mut implementer = kiln_implementer::Implementer::open_with_local_operator(
        db_path,
        enrollment,
        "local:operator",
    )?;
    let seeded_works = items::seed_works_and_plan(&mut implementer)?;
    let seeded_adm = quota::seed_admission(&mut implementer, &seeded_works.work_verified)?;
    Ok(SeedState {
        work_verified: seeded_works.work_verified,
        work_verified_id: seeded_works.work_verified_id,
        attempt1_id: seeded_works.attempt1_id,
        fence1: seeded_works.fence1,
        cand_ref: seeded_works.cand_ref,
        attempt2_id: seeded_works.attempt2_id,
        work_old_id: seeded_works.work_old_id,
        work_plan_id: seeded_works.work_plan_id,
        plan_v1_id: seeded_works.plan_v1_id,
        policy_id: seeded_adm.policy_id,
        root_a_id: seeded_adm.root_a_id,
        child_a_id: seeded_adm.child_a_id,
    })
}
