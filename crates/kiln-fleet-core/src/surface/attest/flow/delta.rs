use alloc::string::ToString;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HcConnectionRegisterPayload {
    pub connection_id: alloc::string::String,
    pub host: alloc::string::String,
}
pub type VerifiedHcConnectionRegister =
    crate::surface::attest::VerifiedAction<HcConnectionRegisterPayload>;

/// Prove that registering a dynamic `hc` connection profile is authorized and non-colliding.
pub fn prove_hc_connection_register(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    connection_id: &str,
    host: &str,
    existing_static_ids: &[&str],
    at_limit: bool,
) -> Result<VerifiedHcConnectionRegister, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::ManageClaims, None)?;
    if at_limit {
        return Err(crate::surface::attest::ActionBlock::HcConnectionLimitReached);
    }
    let id = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        connection_id,
        "connection_id",
        crate::surface::attest::MAX_HC_CONNECTION_ID_BYTES,
    )?;
    if id.eq_ignore_ascii_case(crate::wire_types::HC_CONNECTION_ALL_ID)
        || existing_static_ids
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&id))
    {
        return Err(crate::surface::attest::ActionBlock::HcConnectionStaticOrReserved);
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "connection_id",
            detail: "must contain only ASCII alphanumeric or `._-`".to_string(),
        });
    }
    let host = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        host,
        "host",
        crate::surface::attest::MAX_HC_HOST_BYTES,
    )?;
    Ok(crate::surface::attest::VerifiedAction::new(
        HcConnectionRegisterPayload {
            connection_id: id,
            host,
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HcConnectionRemovePayload {
    pub connection_id: alloc::string::String,
}
pub type VerifiedHcConnectionRemove =
    crate::surface::attest::VerifiedAction<HcConnectionRemovePayload>;

/// Prove that removing a dynamic `hc` connection profile is authorized (owner or Admin).
pub fn prove_hc_connection_remove(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    connection_id: &str,
    is_dynamic_user_connection: bool,
    owner: &str,
) -> Result<VerifiedHcConnectionRemove, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::ManageClaims, None)?;
    let id = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        connection_id,
        "connection_id",
        crate::surface::attest::MAX_HC_CONNECTION_ID_BYTES,
    )?;
    if id.eq_ignore_ascii_case(crate::wire_types::HC_CONNECTION_ALL_ID)
        || !is_dynamic_user_connection
    {
        return Err(crate::surface::attest::ActionBlock::HcConnectionStaticOrReserved);
    }
    if !auth.owns_or_is_admin(owner) {
        return Err(crate::surface::attest::ActionBlock::NotResourceOwner);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        HcConnectionRemovePayload { connection_id: id },
    ))
}
