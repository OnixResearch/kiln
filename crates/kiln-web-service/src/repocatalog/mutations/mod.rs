mod attach;
mod codec;
mod parse;

struct PreparedMutation {
    request_id: String,
    fingerprint: String,
    status: u16,
    action: &'static str,
    record: kiln_ci_core::repository_catalog::RepositoryRecord,
}

impl super::CatalogService {
    pub(super) fn handle_list(
        &self,
        fleet: Option<&crate::fleet::Client>,
    ) -> crate::engine::ApiResponse {
        match self.build_catalog_snapshot(fleet) {
            Ok(snapshot) => {
                if let Ok(mut guard) = self.cached_snapshot.lock() {
                    *guard = Some(snapshot.clone());
                }
                super::json_api_response(200, &snapshot)
            }
            Err((status, code, msg)) => super::error_json(status, code, &msg),
        }
    }

    pub(super) fn handle_refresh(
        &self,
        body: &[u8],
        fleet: Option<&crate::fleet::Client>,
    ) -> crate::engine::ApiResponse {
        if !body.is_empty() && serde_json::from_slice::<super::model::RefreshRequest>(body).is_err()
        {
            return super::error_json(
                400,
                "repository_request_invalid",
                "refresh payload must be empty or {}",
            );
        }
        self.handle_list(fleet)
    }

    pub(super) fn handle_import(
        &self,
        body: &[u8],
        fleet: Option<&crate::fleet::Client>,
    ) -> crate::engine::ApiResponse {
        let req = match parse::parse_import_request(body) {
            Ok(req) => req,
            Err(resp) => return resp,
        };
        let fingerprint = codec::request_fingerprint(&(
            "import",
            req.provider,
            req.role,
            &req.url,
            &req.label,
            &req.default_ref,
            &req.attach_to,
        ));
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut store = match self.load_store() {
            Ok(store) => store,
            Err(msg) => return super::error_json(503, "catalog_store_unavailable", &msg),
        };
        if let Some(resp) = parse::replay_response(&store, &req.request_id, &fingerprint) {
            return resp;
        }
        let endpoint = match kiln_ci_core::repository_catalog::normalize_remote(
            req.provider,
            req.role,
            &req.url,
            req.default_ref.as_deref(),
        ) {
            Ok(ep) => ep,
            Err(diag) => return super::error_json(400, &diag.code, &diag.message),
        };
        let (status, action, record) = match self.apply_import(&mut store, &req, endpoint, fleet) {
            Ok(applied) => applied,
            Err(resp) => return resp,
        };
        let record = self
            .reconcile_single_record(&store.records, &record, fleet)
            .unwrap_or(record);
        self.commit_mutation(
            &mut store,
            PreparedMutation {
                request_id: req.request_id,
                fingerprint,
                status,
                action,
                record,
            },
        )
    }

    pub(super) fn handle_attach_mirror(
        &self,
        id_hex: &str,
        body: &[u8],
        fleet: Option<&crate::fleet::Client>,
    ) -> crate::engine::ApiResponse {
        let (target_id, req) = match parse::parse_attach_mirror_request(id_hex, body) {
            Ok(parsed) => parsed,
            Err(resp) => return resp,
        };
        let fingerprint = codec::request_fingerprint(&(
            "mirror",
            id_hex,
            req.provider,
            req.role,
            &req.url,
            &req.default_ref,
        ));
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut store = match self.load_store() {
            Ok(store) => store,
            Err(msg) => return super::error_json(503, "catalog_store_unavailable", &msg),
        };
        if let Some(resp) = parse::replay_response(&store, &req.request_id, &fingerprint) {
            return resp;
        }
        let endpoint = match kiln_ci_core::repository_catalog::normalize_remote(
            req.provider,
            req.role,
            &req.url,
            req.default_ref.as_deref(),
        ) {
            Ok(ep) => ep,
            Err(diag) => return super::error_json(400, &diag.code, &diag.message),
        };
        let updated = match self.attach_to_existing(&mut store, &target_id, endpoint, None, fleet) {
            Ok(record) => record,
            Err((status, code, msg)) => return super::error_json(status, code, &msg),
        };
        let record = self
            .reconcile_single_record(&store.records, &updated, fleet)
            .unwrap_or(updated);
        self.commit_mutation(
            &mut store,
            PreparedMutation {
                request_id: req.request_id,
                fingerprint,
                status: 200,
                action: "mirror_attached",
                record,
            },
        )
    }

    pub(super) fn handle_remove(&self, id_hex: &str, body: &[u8]) -> crate::engine::ApiResponse {
        let (target_id, req) = match parse::parse_remove_request(id_hex, body) {
            Ok(parsed) => parsed,
            Err(resp) => return resp,
        };
        let fingerprint = codec::request_fingerprint(&("remove", id_hex, &req.reason));
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut store = match self.load_store() {
            Ok(store) => store,
            Err(msg) => return super::error_json(503, "catalog_store_unavailable", &msg),
        };
        if let Some(resp) = parse::replay_response(&store, &req.request_id, &fingerprint) {
            return resp;
        }
        let Some(pos) = store.records.iter().position(|r| r.identity == target_id) else {
            return super::error_json(
                404,
                "repository_not_found",
                "repository is not registered in the imported catalog",
            );
        };
        let mut removed = store.records.remove(pos);
        removed.admission.catalog_imported = false;
        self.commit_mutation(
            &mut store,
            PreparedMutation {
                request_id: req.request_id,
                fingerprint,
                status: 200,
                action: "removed",
                record: removed,
            },
        )
    }

    fn commit_mutation(
        &self,
        store: &mut super::model::CatalogStore,
        mutation: PreparedMutation,
    ) -> crate::engine::ApiResponse {
        let response = super::model::MutationResponse {
            schema: super::MUTATION_SCHEMA.to_owned(),
            action: mutation.action.to_owned(),
            repository: mutation.record,
            already_recorded: false,
            request_id: mutation.request_id.clone(),
        };
        codec::record_request(
            store,
            mutation.request_id,
            mutation.fingerprint,
            mutation.status,
            response.clone(),
        );
        if let Err(msg) = self.save_store(store) {
            return super::error_json(503, "catalog_store_write_failed", &msg);
        }
        if let Ok(mut guard) = self.cached_snapshot.lock() {
            *guard = None;
        }
        super::json_api_response(mutation.status, &response)
    }
}
