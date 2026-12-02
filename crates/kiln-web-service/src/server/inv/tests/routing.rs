//! Query admission and campaign index ordering tests.

#[test]
fn worker_and_mutating_requests_cannot_reach_observation_io() {
    assert!(matches!(
        super::super::admit_request("GET", crate::engine::Role::Worker, "/api/inventory"),
        Err((403, "inventory_forbidden"))
    ));
    assert!(matches!(
        super::super::admit_request("POST", crate::engine::Role::Operator, "/api/inventory"),
        Err((405, "inventory_read_only"))
    ));
    assert!(matches!(
        super::super::admit_request("GET", crate::engine::Role::Viewer, "/api/inventory"),
        Ok(None)
    ));
}

#[test]
fn exact_work_queries_reject_duplicate_unknown_and_encoded_fields() {
    let identity = "a".repeat(64);
    assert!(matches!(
        super::super::admit_request(
            "GET",
            crate::engine::Role::Viewer,
            &format!("/api/inventory?work={identity}")
        ),
        Ok(Some(work)) if work.as_str() == identity
    ));
    for query in [
        "work=short".to_owned(),
        format!("work={identity}&work={identity}"),
        format!("work={identity}&unknown=1"),
        format!("unknown={identity}"),
        format!("work=%61{}", "a".repeat(63)),
        String::new(),
    ] {
        assert!(matches!(
            super::super::admit_request(
                "GET",
                crate::engine::Role::Viewer,
                &format!("/api/inventory?{query}")
            ),
            Err((400, "inventory_work_query_invalid"))
        ));
    }
}

fn assert_invalid_campaign_queries(target: &str) {
    assert_eq!(
        super::super::rollout::query::admit_campaign_request(
            "GET",
            crate::engine::Role::Worker,
            target
        ),
        Err((403, "inventory_forbidden"))
    );
    assert_eq!(
        super::super::rollout::query::admit_campaign_request(
            "GET",
            crate::engine::Role::Worker,
            "/api/implementation/campaigns"
        ),
        Err((403, "inventory_forbidden"))
    );
    assert_eq!(
        super::super::rollout::query::admit_campaign_request(
            "POST",
            crate::engine::Role::Operator,
            "/api/implementation/campaigns"
        ),
        Err((405, "inventory_read_only"))
    );
    assert_eq!(
        super::super::rollout::query::admit_campaign_request(
            "POST",
            crate::engine::Role::Operator,
            target
        ),
        Err((405, "inventory_read_only"))
    );
    for value in [
        String::new(),
        "%00".to_owned(),
        "%FF".to_owned(),
        "%".to_owned(),
        "x&campaign=y".to_owned(),
        "x&unknown=y".to_owned(),
        "x".repeat(kiln_core::implementation::campaign::MAX_ID_BYTES + 1),
    ] {
        assert_eq!(
            super::super::rollout::query::admit_campaign_request(
                "GET",
                crate::engine::Role::Viewer,
                &format!("/api/implementation/campaigns?campaign={value}")
            ),
            Err((400, "campaign_projection_query_invalid"))
        );
    }
    assert_eq!(
        super::super::rollout::query::admit_campaign_request(
            "GET",
            crate::engine::Role::Viewer,
            "/api/implementation/campaigns?unknown=1"
        ),
        Err((400, "campaign_projection_query_invalid"))
    );
}

#[test]
fn campaign_lookup_preserves_opaque_ids_and_rejects_crossed_queries() {
    assert_eq!(
        super::super::rollout::query::admit_campaign_request(
            "GET",
            crate::engine::Role::Viewer,
            "/api/implementation/campaigns"
        ),
        Ok(None)
    );
    let target = "/api/implementation/campaigns?campaign=group%20%CE%B1%2Bbeta%2F..%3Fx";
    assert_eq!(
        super::super::rollout::query::admit_campaign_request(
            "GET",
            crate::engine::Role::Viewer,
            target
        ),
        Ok(Some("group α+beta/..?x".into()))
    );
    for (value, expected) in [
        (".", "."),
        ("..", ".."),
        ("a%26campaign%3Db", "a&campaign=b"),
    ] {
        assert_eq!(
            super::super::rollout::query::admit_campaign_request(
                "GET",
                crate::engine::Role::Viewer,
                &format!("/api/implementation/campaigns?campaign={value}")
            ),
            Ok(Some(expected.to_owned()))
        );
    }
    assert_invalid_campaign_queries(target);
}

fn seed_campaign_index_store(db_path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut store =
        kiln_implementer::campaign::CampaignStore::open(db_path).map_err(std::io::Error::other)?;
    let hash = super::repeat_hash("a")?;
    store
        .start(super::sample_contract("camp-done", "/repo", &hash))
        .map_err(std::io::Error::other)?;
    store
        .cancel("camp-done", 1)
        .map_err(std::io::Error::other)?;
    store
        .start(super::sample_contract("camp-older", "/repo", &hash))
        .map_err(std::io::Error::other)?;
    store
        .start(super::sample_contract("camp-newer", "/repo", &hash))
        .map_err(std::io::Error::other)?;
    let mut newer_state = store
        .inspect("camp-newer")
        .map_err(std::io::Error::other)?
        .ok_or("missing")?;
    newer_state.decisions.insert(
        hash.clone(),
        kiln_core::implementation::campaign::HumanDecisionRequest {
            identity: hash.clone(),
            kind: kiln_core::implementation::campaign::DecisionKind::Preference,
            member: "change:chg-1".to_owned(),
            work_identity: None,
            decision_revision: None,
            policy_identity: hash,
            candidate_identity: None,
            state: kiln_core::implementation::campaign::DecisionRequestState::Outstanding,
            created_ms: 9_000,
            question: "Proceed?".to_owned(),
            options: vec!["yes".to_owned()],
            recommendation: None,
            priority: 1,
            pending_reason: None,
            resolved_answer: None,
            active_effort_ms: None,
        },
    );
    let newer_bytes = serde_json::to_vec(&newer_state)?;
    let write_conn = rusqlite::Connection::open(db_path)?;
    write_conn.execute(
        "UPDATE implementation_campaign SET version = 2, bytes = ?1 WHERE campaign_id = 'camp-newer'",
        rusqlite::params![newer_bytes],
    )?;
    Ok(())
}

#[test]
fn campaign_index_orders_active_campaigns_and_handles_empty_or_corrupt_stores()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let empty_db = dir.path().join("empty.sqlite");
    let conn = rusqlite::Connection::open(&empty_db)?;
    drop(conn);
    let empty =
        super::super::rollout::db::read_campaign_index(&empty_db).map_err(std::io::Error::other)?;
    assert_eq!(
        empty.schema,
        super::super::rollout::query::CAMPAIGN_INDEX_SCHEMA
    );
    assert!(empty.campaigns.is_empty());
    assert!(!empty.is_truncated);

    let db_path = dir.path().join("campaigns.sqlite");
    let _store =
        kiln_implementer::campaign::CampaignStore::open(&db_path).map_err(std::io::Error::other)?;
    let empty_table =
        super::super::rollout::db::read_campaign_index(&db_path).map_err(std::io::Error::other)?;
    assert!(empty_table.campaigns.is_empty());

    seed_campaign_index_store(&db_path)?;
    let index =
        super::super::rollout::db::read_campaign_index(&db_path).map_err(std::io::Error::other)?;
    let [first, second, third] = index.campaigns.as_slice() else {
        return Err("expected 3 campaigns".into());
    };
    assert_eq!(first.campaign_id, "camp-newer");
    assert_eq!(first.pending_decisions, 1);
    assert_eq!(first.updated_at, Some(9_000));
    assert_eq!(first.status, "waiting");
    assert_eq!(second.campaign_id, "camp-older");
    assert_eq!(third.campaign_id, "camp-done");
    assert_eq!(third.status, "cancelled");

    let write_conn = rusqlite::Connection::open(&db_path)?;
    write_conn.execute(
        "UPDATE implementation_campaign SET bytes = ?1 WHERE campaign_id = 'camp-older'",
        rusqlite::params![b"{bad json".to_vec()],
    )?;
    assert_eq!(
        super::super::rollout::db::read_campaign_index(&db_path).err(),
        Some("campaign_projection_record_invalid")
    );
    Ok(())
}
