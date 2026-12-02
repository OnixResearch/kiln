fn pub_bytes(seed: &[u8; 32]) -> [u8; 32] {
    ed25519_dalek::SigningKey::from_bytes(seed)
        .verifying_key()
        .to_bytes()
}

#[test]
fn rcan_root_to_attenuated_child_delegation_verifies_end_to_end() -> Result<(), String> {
    let issuer = super::super::WorkloadIdentityIssuer::new_ephemeral(
        "https://kiln.internal:8095".to_owned(),
        vec!["kiln-deploy".to_owned(), "nix-cache".to_owned()],
    )?;
    let root_pub = issuer.public_key_bytes();
    let worker_seed = zeroize::Zeroizing::new([11u8; 32]);
    let worker_pub = pub_bytes(&worker_seed);
    let runner_seed = zeroize::Zeroizing::new([22u8; 32]);
    let runner_pub = pub_bytes(&runner_seed);

    let now_secs = 1_750_000_000_u64;
    let root_cap = super::super::RcanCapability {
        audience: "kiln-deploy".to_owned(),
        scope: "kiln://repo/OnixResearch/kiln".to_owned(),
        actions: vec!["read".to_owned(), "deploy".to_owned()],
    };
    let root_chain = issuer.issue_rcan_root_delegation(&worker_pub, &root_cap, now_secs, 300)?;
    assert_eq!(root_chain.len(), 1);

    let child_cap = super::super::RcanCapability {
        audience: "kiln-deploy".to_owned(),
        scope: "kiln://repo/OnixResearch/kiln/main".to_owned(),
        actions: vec!["deploy".to_owned()],
    };
    let child_chain =
        super::super::mint_rcan_delegation(&super::super::RcanDelegationMintRequest {
            issuer_seed: &worker_seed,
            audience_public_key: &runner_pub,
            capability: &child_cap,
            parent_chain: &root_chain,
            now_secs: now_secs.saturating_add(10),
            ttl_secs: 120,
        })?;
    assert_eq!(child_chain.len(), 2);

    let verified = super::super::verify_rcan_delegation(
        &child_chain,
        &root_pub,
        &runner_pub,
        &child_cap,
        now_secs.saturating_add(20),
    )?;
    assert_eq!(verified.root_public_key, root_pub);
    assert_eq!(verified.invoker_public_key, runner_pub);
    assert_eq!(verified.capability, child_cap);
    assert_eq!(verified.expires_at_secs, now_secs.saturating_add(130));
    assert_eq!(verified.depth, 2);
    Ok(())
}

#[test]
fn rcan_delegation_rejects_scope_and_action_escalation() -> Result<(), String> {
    let root_seed = zeroize::Zeroizing::new([31u8; 32]);
    let child_seed = zeroize::Zeroizing::new([32u8; 32]);
    let child_pub = pub_bytes(&child_seed);
    let leaf_pub = pub_bytes(&[33u8; 32]);
    let now_secs = 1_750_000_000_u64;
    let root_cap = super::super::RcanCapability {
        audience: "kiln-deploy".to_owned(),
        scope: "kiln://repo/OnixResearch/kiln".to_owned(),
        actions: vec!["read".to_owned()],
    };
    let root_chain =
        super::super::mint_rcan_delegation(&super::super::RcanDelegationMintRequest {
            issuer_seed: &root_seed,
            audience_public_key: &child_pub,
            capability: &root_cap,
            parent_chain: &[],
            now_secs,
            ttl_secs: 120,
        })?;
    let sibling_cap = super::super::RcanCapability {
        audience: "kiln-deploy".to_owned(),
        scope: "kiln://repo/OnixResearch/kiln-evil".to_owned(),
        actions: vec!["read".to_owned()],
    };
    let scope_err = super::super::mint_rcan_delegation(&super::super::RcanDelegationMintRequest {
        issuer_seed: &child_seed,
        audience_public_key: &leaf_pub,
        capability: &sibling_cap,
        parent_chain: &root_chain,
        now_secs,
        ttl_secs: 60,
    })
    .err()
    .ok_or_else(|| "expected scope escalation rejection".to_owned())?;
    assert!(scope_err.starts_with("rcan_delegation_scope_escalation:"));

    let action_esc_cap = super::super::RcanCapability {
        audience: "kiln-deploy".to_owned(),
        scope: "kiln://repo/OnixResearch/kiln/main".to_owned(),
        actions: vec!["read".to_owned(), "deploy".to_owned()],
    };
    let action_err = super::super::mint_rcan_delegation(&super::super::RcanDelegationMintRequest {
        issuer_seed: &child_seed,
        audience_public_key: &leaf_pub,
        capability: &action_esc_cap,
        parent_chain: &root_chain,
        now_secs,
        ttl_secs: 60,
    })
    .err()
    .ok_or_else(|| "expected action escalation rejection".to_owned())?;
    assert!(action_err.starts_with("rcan_delegation_scope_escalation:"));
    Ok(())
}

#[test]
fn rcan_delegation_rejects_expiry_escalation_and_expired_chain() -> Result<(), String> {
    let root_seed = zeroize::Zeroizing::new([31u8; 32]);
    let root_pub = pub_bytes(&root_seed);
    let child_seed = zeroize::Zeroizing::new([32u8; 32]);
    let child_pub = pub_bytes(&child_seed);
    let leaf_pub = pub_bytes(&[33u8; 32]);
    let now_secs = 1_750_000_000_u64;
    let root_cap = super::super::RcanCapability {
        audience: "kiln-deploy".to_owned(),
        scope: "kiln://repo/OnixResearch/kiln".to_owned(),
        actions: vec!["read".to_owned()],
    };
    let root_chain =
        super::super::mint_rcan_delegation(&super::super::RcanDelegationMintRequest {
            issuer_seed: &root_seed,
            audience_public_key: &child_pub,
            capability: &root_cap,
            parent_chain: &[],
            now_secs,
            ttl_secs: 120,
        })?;
    let valid_child_cap = super::super::RcanCapability {
        audience: "kiln-deploy".to_owned(),
        scope: "kiln://repo/OnixResearch/kiln/main".to_owned(),
        actions: vec!["read".to_owned()],
    };
    let exp_esc_err =
        super::super::mint_rcan_delegation(&super::super::RcanDelegationMintRequest {
            issuer_seed: &child_seed,
            audience_public_key: &leaf_pub,
            capability: &valid_child_cap,
            parent_chain: &root_chain,
            now_secs: now_secs.saturating_add(10),
            ttl_secs: 200,
        })
        .err()
        .ok_or_else(|| "expected expiry escalation rejection".to_owned())?;
    assert!(exp_esc_err.starts_with("rcan_delegation_expiry_escalation:"));

    let valid_child_chain =
        super::super::mint_rcan_delegation(&super::super::RcanDelegationMintRequest {
            issuer_seed: &child_seed,
            audience_public_key: &leaf_pub,
            capability: &valid_child_cap,
            parent_chain: &root_chain,
            now_secs,
            ttl_secs: 60,
        })?;
    let expired_err = super::super::verify_rcan_delegation(
        &valid_child_chain,
        &root_pub,
        &leaf_pub,
        &valid_child_cap,
        now_secs.saturating_add(61),
    )
    .err()
    .ok_or_else(|| "expected expired delegation rejection".to_owned())?;
    assert!(expired_err.starts_with("rcan_delegation_expired:"));
    Ok(())
}

#[test]
fn rcan_delegation_rejects_audience_mismatch_tamper_and_excess_depth() -> Result<(), String> {
    let root_seed = zeroize::Zeroizing::new([31u8; 32]);
    let root_pub = pub_bytes(&root_seed);
    let child_seed = zeroize::Zeroizing::new([32u8; 32]);
    let child_pub = pub_bytes(&child_seed);
    let leaf_pub = pub_bytes(&[33u8; 32]);
    let now_secs = 1_750_000_000_u64;
    let root_cap = super::super::RcanCapability {
        audience: "kiln-deploy".to_owned(),
        scope: "kiln://repo/OnixResearch/kiln".to_owned(),
        actions: vec!["read".to_owned()],
    };
    let root_chain =
        super::super::mint_rcan_delegation(&super::super::RcanDelegationMintRequest {
            issuer_seed: &root_seed,
            audience_public_key: &child_pub,
            capability: &root_cap,
            parent_chain: &[],
            now_secs,
            ttl_secs: 120,
        })?;
    let valid_child_cap = super::super::RcanCapability {
        audience: "kiln-deploy".to_owned(),
        scope: "kiln://repo/OnixResearch/kiln/main".to_owned(),
        actions: vec!["read".to_owned()],
    };
    let valid_child_chain =
        super::super::mint_rcan_delegation(&super::super::RcanDelegationMintRequest {
            issuer_seed: &child_seed,
            audience_public_key: &leaf_pub,
            capability: &valid_child_cap,
            parent_chain: &root_chain,
            now_secs,
            ttl_secs: 60,
        })?;
    let wrong_aud_req = super::super::RcanCapability {
        audience: "nix-cache".to_owned(),
        scope: "kiln://repo/OnixResearch/kiln/main".to_owned(),
        actions: vec!["read".to_owned()],
    };
    let aud_err = super::super::verify_rcan_delegation(
        &valid_child_chain,
        &root_pub,
        &leaf_pub,
        &wrong_aud_req,
        now_secs.saturating_add(10),
    )
    .err()
    .ok_or_else(|| "expected audience mismatch rejection".to_owned())?;
    assert!(aud_err.starts_with("rcan_delegation_audience_mismatch:"));
    verify_tamper_rejected(
        valid_child_chain,
        &root_pub,
        &leaf_pub,
        &valid_child_cap,
        now_secs,
    )?;
    super::bounds::verify_depth_limit(root_chain, root_pub, child_seed, &valid_child_cap, now_secs)
}

fn verify_tamper_rejected(
    mut tampered_chain: Vec<Vec<u8>>,
    root_pub: &[u8; 32],
    leaf_pub: &[u8; 32],
    valid_child_cap: &super::super::RcanCapability,
    now_secs: u64,
) -> Result<(), String> {
    if let Some(last_tok) = tampered_chain.last_mut()
        && let Some(last_byte) = last_tok.last_mut()
    {
        *last_byte ^= 0xFF;
    }
    let sig_err = super::super::verify_rcan_delegation(
        &tampered_chain,
        root_pub,
        leaf_pub,
        valid_child_cap,
        now_secs.saturating_add(10),
    )
    .err()
    .ok_or_else(|| "expected tampered signature rejection".to_owned())?;
    assert!(sig_err.starts_with("rcan_delegation_signature:"));
    Ok(())
}
