pub(super) fn replay_response(
    store: &super::super::model::CatalogStore,
    request_id: &str,
    fingerprint: &str,
) -> Option<crate::engine::ApiResponse> {
    super::codec::check_request_replay(store, request_id, fingerprint).map(|replay| match replay {
        Ok(mut resp) => {
            resp.already_recorded = true;
            super::super::json_api_response(200, &resp)
        }
        Err(()) => super::super::error_json(
            409,
            "request_id_conflict",
            "request_id was already used with a different payload",
        ),
    })
}

pub(super) fn parse_import_request(
    body: &[u8],
) -> Result<super::super::model::ImportRequest, crate::engine::ApiResponse> {
    let req: super::super::model::ImportRequest = serde_json::from_slice(body).map_err(|_| {
        super::super::error_json(
            400,
            "repository_request_invalid",
            "import payload is malformed or contains unknown fields",
        )
    })?;
    if !crate::profile::identifier(&req.request_id) {
        return Err(super::super::error_json(
            400,
            "request_id_invalid",
            "request_id must be a bounded identifier",
        ));
    }
    if let Some(ref label) = req.label
        && (label.trim().is_empty()
            || label.len() > kiln_ci_core::repository_catalog::MAX_SLUG_BYTES
            || label.chars().any(char::is_control))
    {
        return Err(super::super::error_json(
            400,
            "invalid_repository_label",
            "repository label must be non-empty, bounded, and free of control characters",
        ));
    }
    Ok(req)
}

pub(super) fn parse_attach_mirror_request(
    id_hex: &str,
    body: &[u8],
) -> Result<
    (
        kiln_types::ContentId,
        super::super::model::AttachMirrorRequest,
    ),
    crate::engine::ApiResponse,
> {
    let Some(target_id) = super::codec::parse_content_id(id_hex) else {
        return Err(super::super::error_json(
            400,
            "repository_id_invalid",
            "repository id must be a 64-character lowercase BLAKE3 hex identity",
        ));
    };
    let req: super::super::model::AttachMirrorRequest =
        serde_json::from_slice(body).map_err(|_| {
            super::super::error_json(
                400,
                "repository_request_invalid",
                "mirror payload is malformed or contains unknown fields",
            )
        })?;
    if !crate::profile::identifier(&req.request_id) {
        return Err(super::super::error_json(
            400,
            "request_id_invalid",
            "request_id must be a bounded identifier",
        ));
    }
    Ok((target_id, req))
}

pub(super) fn parse_remove_request(
    id_hex: &str,
    body: &[u8],
) -> Result<(kiln_types::ContentId, super::super::model::RemoveRequest), crate::engine::ApiResponse>
{
    let Some(target_id) = super::codec::parse_content_id(id_hex) else {
        return Err(super::super::error_json(
            400,
            "repository_id_invalid",
            "repository id must be a 64-character lowercase BLAKE3 hex identity",
        ));
    };
    let req: super::super::model::RemoveRequest = serde_json::from_slice(body).map_err(|_| {
        super::super::error_json(
            400,
            "repository_request_invalid",
            "remove payload is malformed or contains unknown fields",
        )
    })?;
    if !crate::profile::identifier(&req.request_id) {
        return Err(super::super::error_json(
            400,
            "request_id_invalid",
            "request_id must be a bounded identifier",
        ));
    }
    if req.reason.trim().is_empty()
        || req.reason.len() > super::codec::MAX_REASON_BYTES
        || req.reason.chars().any(char::is_control)
    {
        return Err(super::super::error_json(
            400,
            "reason_invalid",
            "removal reason must be non-empty, bounded, and free of control characters",
        ));
    }
    Ok((target_id, req))
}
