use alloc::string::ToString;

const fn sample_spec() -> super::super::model::FleetRpcSpec {
    super::super::model::FleetRpcSpec {
        id: "fleet.sample.read",
        method: super::super::model::HttpMethod::Get,
        path: "/v1/sample",
        access: super::super::model::AccessTier::PublicRead,
        cli_command: Some("sample"),
        mcp_tool: Some("kiln_sample"),
        web_proxy: super::super::model::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/sample",
    }
}

#[test]
fn validate_rpc_registry_rejects_duplicate_entries() {
    let base = sample_spec();

    let dup_route = [
        base,
        super::super::model::FleetRpcSpec {
            id: "fleet.sample.read.two",
            mcp_tool: Some("kiln_sample_two"),
            ..base
        },
    ];
    assert!(super::super::check::validate_rpc_registry(&dup_route).is_err());

    let dup_id = [
        base,
        super::super::model::FleetRpcSpec {
            method: super::super::model::HttpMethod::Post,
            path: "/v1/sample/other",
            access: super::super::model::AccessTier::PeerWrite,
            mcp_tool: Some("kiln_sample_other"),
            authority_route: "POST /v1/sample/other",
            ..base
        },
    ];
    assert!(super::super::check::validate_rpc_registry(&dup_id).is_err());

    let dup_mcp = [
        base,
        super::super::model::FleetRpcSpec {
            id: "fleet.sample.other",
            path: "/v1/sample/other",
            authority_route: "GET /v1/sample/other",
            ..base
        },
    ];
    assert!(super::super::check::validate_rpc_registry(&dup_mcp).is_err());
}

#[test]
fn validate_rpc_registry_rejects_bad_paths_and_policies() {
    let base = sample_spec();

    let bad_prefix = [super::super::model::FleetRpcSpec {
        path: "/api/fleet/sample",
        authority_route: "GET /api/fleet/sample",
        ..base
    }];
    assert!(super::super::check::validate_rpc_registry(&bad_prefix).is_err());

    let mismatched_authority = [super::super::model::FleetRpcSpec {
        authority_route: "POST /v1/sample",
        ..base
    }];
    assert!(super::super::check::validate_rpc_registry(&mismatched_authority).is_err());

    let empty_id = [super::super::model::FleetRpcSpec { id: "", ..base }];
    assert!(super::super::check::validate_rpc_registry(&empty_id).is_err());

    let get_write = [super::super::model::FleetRpcSpec {
        access: super::super::model::AccessTier::OperatorWrite,
        ..base
    }];
    assert!(super::super::check::validate_rpc_registry(&get_write).is_err());

    let bad_proxy_policy = [super::super::model::FleetRpcSpec {
        path: "/v1/sample/{id}",
        authority_route: "GET /v1/sample/{id}",
        web_proxy: super::super::model::WebProxyPolicy::ExactPath,
        ..base
    }];
    assert!(super::super::check::validate_rpc_registry(&bad_proxy_policy).is_err());
}

#[test]
fn lookup_rpc_rejects_wrong_method_traversal_and_unknown_paths() {
    let get = super::super::model::HttpMethod::Get;
    let post = super::super::model::HttpMethod::Post;
    for (method, path) in [
        (post, "/v1/snapshot"),
        (get, "/v1/claims/renew-session"),
        (post, "/v1/claims/renew-session/extra"),
        (post, "/v1/slurm/status"),
        (get, "/v1/slurm/submit"),
        (post, "/v1/slurm/jobs/job-42"),
        (get, "/v1/slurm/jobs/job-42/cancel"),
        (get, "/v1/projects/sync-cairns"),
        (post, "/v1/projects/sync-cairns/extra"),
        (get, "/v1/slurm/cairn-dag/launch"),
        (post, "/v1/slurm/cairn-dag/launch/extra"),
        (post, "/v1/hc/connections"),
        (get, "/v1/hc/connections/register"),
        (get, "/v1/hc/connections/remove"),
        (post, "/v1/hc/connections/register/extra"),
        (get, "/v1/machines/aspen3/pause"),
        (post, "/v1/machines/aspen3/pause/.."),
        (get, "/v1/machines/../claims"),
        (get, "/v1/snapshot/."),
        (get, "/v1/snapshot/"),
        (get, "/v1//snapshot"),
        (get, "/v1/snapshot?since=1"),
        (get, "/v1/snapshot#frag"),
        (post, "/v1/machines/{name}/pause"),
        (get, "/v1/merge-train/flush"),
        (post, "/v1/merge-train/flush/extra"),
        (get, "/v1/merge-train/derivation"),
        (post, "/v1/merge-train/derivation/extra"),
        (get, "/v1/merge-train/proof"),
        (post, "/v1/merge-train/proof/extra"),
        (get, "/v1/unknown"),
        (get, "/v2/snapshot"),
    ] {
        assert_eq!(super::super::resolve::lookup_rpc(method, path), None);
    }
}

#[test]
fn merge_train_flush_request_roundtrips_and_rejects_unknown_fields() {
    let empty = crate::wire_types::MergeTrainFlushRequest::default();
    let empty_json = serde_json::to_string(&empty).unwrap_or_default();
    assert_eq!(empty_json, "{}");
    assert_eq!(
        serde_json::from_str::<crate::wire_types::MergeTrainFlushRequest>("{}").ok(),
        Some(empty)
    );

    let with_actor = crate::wire_types::MergeTrainFlushRequest {
        actor: Some("operator@onix.dev".to_string()),
    };
    let with_actor_json = serde_json::to_string(&with_actor).unwrap_or_default();
    assert!(with_actor_json.contains("\"actor\":\"operator@onix.dev\""));
    assert_eq!(
        serde_json::from_str::<crate::wire_types::MergeTrainFlushRequest>(&with_actor_json).ok(),
        Some(with_actor)
    );

    assert!(
        serde_json::from_str::<crate::wire_types::MergeTrainFlushRequest>(
            r#"{"actor":"op","unexpected":true}"#
        )
        .is_err()
    );
}

#[test]
fn merge_train_attach_derivation_request_roundtrips_and_rejects_unknown_fields() {
    let digest_a = alloc::format!("blake3:{}", "a".repeat(64));
    let digest_b = alloc::format!("blake3:{}", "b".repeat(64));
    let digest_c = alloc::format!("blake3:{}", "c".repeat(64));
    let request = crate::wire_types::MergeTrainAttachDerivationRequest {
        pr_number: 42,
        actor: Some("operator@onix.dev".to_string()),
        derivation: crate::wire_types::MergeTrainDerivationInput {
            derivation_blake3: digest_a.clone(),
            parent_tree_blake3: digest_b.clone(),
            output_tree_blake3: digest_c.clone(),
            op_kind: "ast-refactor".to_string(),
            early_cutoff_hit: true,
        },
    };
    let encoded = serde_json::to_string(&request).unwrap_or_default();
    assert_eq!(
        serde_json::from_str::<crate::wire_types::MergeTrainAttachDerivationRequest>(&encoded).ok(),
        Some(request)
    );

    let default_cutoff_json = alloc::format!(
        r#"{{"pr_number":42,"derivation":{{"derivation_blake3":"{digest_a}","parent_tree_blake3":"{digest_b}","output_tree_blake3":"{digest_c}","op_kind":"lint"}}}}"#
    );
    let parsed = serde_json::from_str::<crate::wire_types::MergeTrainAttachDerivationRequest>(
        &default_cutoff_json,
    )
    .ok();
    assert_eq!(
        parsed.as_ref().map(|item| item.derivation.early_cutoff_hit),
        Some(false)
    );
    assert_eq!(parsed.as_ref().and_then(|item| item.actor.as_deref()), None);

    let unknown_outer = alloc::format!(
        r#"{{"pr_number":42,"unexpected":1,"derivation":{{"derivation_blake3":"{digest_a}","parent_tree_blake3":"{digest_b}","output_tree_blake3":"{digest_c}","op_kind":"lint"}}}}"#
    );
    assert!(
        serde_json::from_str::<crate::wire_types::MergeTrainAttachDerivationRequest>(
            &unknown_outer
        )
        .is_err()
    );

    let unknown_inner = alloc::format!(
        r#"{{"pr_number":42,"derivation":{{"derivation_blake3":"{digest_a}","parent_tree_blake3":"{digest_b}","output_tree_blake3":"{digest_c}","op_kind":"lint","extra":true}}}}"#
    );
    assert!(
        serde_json::from_str::<crate::wire_types::MergeTrainAttachDerivationRequest>(
            &unknown_inner
        )
        .is_err()
    );
}

#[test]
fn merge_train_record_proof_request_roundtrips_and_rejects_unknown_fields() {
    let base_tree = alloc::format!("blake3:{}", "1".repeat(64));
    let ab_tree = alloc::format!("blake3:{}", "2".repeat(64));
    let proof_digest = alloc::format!("blake3:{}", "3".repeat(64));
    let request = crate::wire_types::MergeTrainRecordProofRequest {
        actor: Some("verifier@onix.dev".to_string()),
        pr_a: 101,
        pr_b: 102,
        base_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
        base_tree_blake3: base_tree.clone(),
        ab_tree_blake3: ab_tree.clone(),
        ba_tree_blake3: ab_tree.clone(),
        proof_blake3: proof_digest.clone(),
        disjoint_paths: true,
    };
    let encoded = serde_json::to_string(&request).unwrap_or_default();
    assert_eq!(
        serde_json::from_str::<crate::wire_types::MergeTrainRecordProofRequest>(&encoded).ok(),
        Some(request)
    );

    let default_disjoint = alloc::format!(
        r#"{{"pr_a":101,"pr_b":102,"base_sha":"0123456789abcdef0123456789abcdef01234567","base_tree_blake3":"{base_tree}","ab_tree_blake3":"{ab_tree}","ba_tree_blake3":"{ab_tree}","proof_blake3":"{proof_digest}"}}"#
    );
    let parsed =
        serde_json::from_str::<crate::wire_types::MergeTrainRecordProofRequest>(&default_disjoint)
            .ok();
    assert_eq!(parsed.as_ref().map(|item| item.disjoint_paths), Some(false));
    assert_eq!(parsed.as_ref().and_then(|item| item.actor.as_deref()), None);

    let unknown_field = alloc::format!(
        r#"{{"pr_a":101,"pr_b":102,"base_sha":"0123456789abcdef0123456789abcdef01234567","base_tree_blake3":"{base_tree}","ab_tree_blake3":"{ab_tree}","ba_tree_blake3":"{ab_tree}","proof_blake3":"{proof_digest}","unexpected":true}}"#
    );
    assert!(
        serde_json::from_str::<crate::wire_types::MergeTrainRecordProofRequest>(&unknown_field)
            .is_err()
    );
}
