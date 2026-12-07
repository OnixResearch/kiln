const MAX_REQUEST_LEDGER: usize = 512;
pub(super) const MAX_REASON_BYTES: usize = 512;

pub(super) fn parse_content_id(raw: &str) -> Option<kiln_types::ContentId> {
    if raw.len() != blake3::OUT_LEN * 2
        || !raw
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    kiln_types::ContentId::from_blake3_hex(raw).ok()
}

pub(super) fn request_fingerprint<T: serde::Serialize>(value: &T) -> String {
    let encoded = serde_json::to_vec(value).unwrap_or_else(|_| Vec::new());
    blake3::hash(&encoded).to_hex().to_string()
}

pub(super) fn check_request_replay(
    store: &super::super::model::CatalogStore,
    request_id: &str,
    fingerprint: &str,
) -> Option<Result<super::super::model::MutationResponse, ()>> {
    store
        .requests
        .iter()
        .find(|entry| entry.request_id == request_id)
        .map(|entry| {
            if entry.fingerprint == fingerprint {
                Ok(entry.response.clone())
            } else {
                Err(())
            }
        })
}

pub(super) fn record_request(
    store: &mut super::super::model::CatalogStore,
    request_id: String,
    fingerprint: String,
    status: u16,
    response: super::super::model::MutationResponse,
) {
    if store.requests.len() >= MAX_REQUEST_LEDGER {
        let excess = store
            .requests
            .len()
            .saturating_add(1)
            .saturating_sub(MAX_REQUEST_LEDGER);
        store.requests.drain(0..excess);
    }
    store
        .requests
        .push(super::super::model::RecordedRequestEntry {
            request_id,
            fingerprint,
            status,
            response,
        });
}

pub(super) fn check_import_duplicate(
    records: &[kiln_ci_core::repository_catalog::RepositoryRecord],
    endpoint: &kiln_ci_core::repository_catalog::RemoteEndpoint,
) -> Option<(&'static str, &'static str)> {
    for record in records {
        let is_same_remote = record.remotes.iter().any(|r| {
            r.provider == endpoint.provider && r.normalized_key == endpoint.normalized_key
        }) || record.canonical.as_ref().is_some_and(|c| {
            c.provider == endpoint.provider && c.normalized_key == endpoint.normalized_key
        });
        if is_same_remote {
            if endpoint.role == kiln_ci_core::repository_catalog::RemoteRole::Canonical
                && record.canonical.is_some()
            {
                return Some((
                    "duplicate_canonical_remote",
                    "a canonical remote is already registered for this repository",
                ));
            }
            return Some((
                "duplicate_remote",
                "remote endpoint is already registered in the catalog",
            ));
        }
    }
    None
}

pub(super) fn map_diagnostic_status(code: &str) -> u16 {
    match code {
        "duplicate_canonical_remote"
        | "duplicate_remote"
        | "remote_limit_exceeded"
        | "catalog_limit_exceeded" => 409,
        _ => 400,
    }
}

pub(super) fn static_code(code: &str) -> &'static str {
    match code {
        "duplicate_canonical_remote" => "duplicate_canonical_remote",
        "duplicate_remote" => "duplicate_remote",
        "remote_limit_exceeded" => "remote_limit_exceeded",
        "catalog_limit_exceeded" => "catalog_limit_exceeded",
        "embedded_credentials" => "embedded_credentials",
        "invalid_radicle_rid" => "invalid_radicle_rid",
        "invalid_radicle_rid_length" => "invalid_radicle_rid_length",
        "invalid_radicle_rid_base58" => "invalid_radicle_rid_base58",
        "ssrf_ip_literal_rejected" => "ssrf_ip_literal_rejected",
        "ssrf_loopback_rejected" => "ssrf_loopback_rejected",
        "invalid_github_url" => "invalid_github_url",
        "invalid_github_host" => "invalid_github_host",
        "invalid_gitea_url" => "invalid_gitea_url",
        "invalid_gitea_host" => "invalid_gitea_host",
        "invalid_gitea_port" => "invalid_gitea_port",
        "invalid_ssh_userinfo" => "invalid_ssh_userinfo",
        "invalid_repo_path" => "invalid_repo_path",
        "invalid_repo_segment" => "invalid_repo_segment",
        "invalid_default_ref" => "invalid_default_ref",
        "invalid_repository_label" => "invalid_repository_label",
        _ => "repository_request_invalid",
    }
}
