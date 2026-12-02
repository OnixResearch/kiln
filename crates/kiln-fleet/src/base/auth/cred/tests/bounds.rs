pub(super) fn verify_depth_limit(
    mut chain: Vec<Vec<u8>>,
    root_pub: [u8; 32],
    mut current_seed: zeroize::Zeroizing<[u8; 32]>,
    valid_child_cap: &super::super::RcanCapability,
    now_secs: u64,
) -> Result<(), String> {
    for step in 2..=super::super::MAX_RCAN_DELEGATION_DEPTH {
        let seed_byte =
            u8::try_from(40_usize.saturating_add(step)).map_err(|error| error.to_string())?;
        let next_seed = zeroize::Zeroizing::new([seed_byte; 32]);
        let next_pub = ed25519_dalek::SigningKey::from_bytes(&next_seed)
            .verifying_key()
            .to_bytes();
        chain = super::super::mint_rcan_delegation(&super::super::RcanDelegationMintRequest {
            issuer_seed: &current_seed,
            audience_public_key: &next_pub,
            capability: valid_child_cap,
            parent_chain: &chain,
            now_secs,
            ttl_secs: 60,
        })?;
        current_seed = next_seed;
    }
    assert_eq!(chain.len(), super::super::MAX_RCAN_DELEGATION_DEPTH);

    let extra_pub = ed25519_dalek::SigningKey::from_bytes(&[77u8; 32])
        .verifying_key()
        .to_bytes();
    let depth_err = super::super::mint_rcan_delegation(&super::super::RcanDelegationMintRequest {
        issuer_seed: &current_seed,
        audience_public_key: &extra_pub,
        capability: valid_child_cap,
        parent_chain: &chain,
        now_secs,
        ttl_secs: 60,
    })
    .err()
    .ok_or_else(|| "expected depth exceeded rejection".to_owned())?;
    assert!(
        depth_err.starts_with("rcan_delegation_depth_exceeded:"),
        "{depth_err}"
    );

    let mut overlong = chain;
    overlong.push(vec![0u8; 4]);
    let verify_depth_err = super::super::verify_rcan_delegation(
        &overlong,
        &root_pub,
        &extra_pub,
        valid_child_cap,
        now_secs,
    )
    .err()
    .ok_or_else(|| "expected verify depth exceeded rejection".to_owned())?;
    assert!(
        verify_depth_err.starts_with("rcan_delegation_depth_exceeded:"),
        "{verify_depth_err}"
    );
    Ok(())
}
