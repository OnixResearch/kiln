impl super::super::CatalogService {
    pub(super) fn apply_import(
        &self,
        store: &mut super::super::model::CatalogStore,
        req: &super::super::model::ImportRequest,
        endpoint: kiln_ci_core::repository_catalog::RemoteEndpoint,
        fleet: Option<&crate::fleet::Client>,
    ) -> Result<
        (
            u16,
            &'static str,
            kiln_ci_core::repository_catalog::RepositoryRecord,
        ),
        crate::engine::ApiResponse,
    > {
        if let Some(ref attach_hex) = req.attach_to {
            let Some(target_id) = super::codec::parse_content_id(attach_hex) else {
                return Err(super::super::error_json(
                    400,
                    "repository_id_invalid",
                    "attach_to must be a 64-character lowercase BLAKE3 hex identity",
                ));
            };
            return self
                .attach_to_existing(store, &target_id, endpoint, req.label.clone(), fleet)
                .map(|record| (200_u16, "mirror_attached", record))
                .map_err(|(status, code, msg)| super::super::error_json(status, code, &msg));
        }
        if let Some((code, msg)) = super::codec::check_import_duplicate(&store.records, &endpoint) {
            return Err(super::super::error_json(409, code, msg));
        }
        if store.records.len() >= kiln_ci_core::repository_catalog::MAX_CATALOG_REPOS {
            return Err(super::super::error_json(
                409,
                "catalog_limit_exceeded",
                "repository catalog has reached MAX_CATALOG_REPOS",
            ));
        }
        let record = kiln_ci_core::repository_catalog::build_repository_record(
            endpoint,
            Vec::new(),
            req.label.clone(),
            kiln_ci_core::repository_catalog::RepositoryAdmission {
                catalog_imported: true,
                ci_configured: false,
                source_configured: false,
                fleet_enrolled: false,
            },
        )
        .map_err(|diag| super::super::error_json(400, &diag.code, &diag.message))?;
        store.records.push(record.clone());
        Ok((201_u16, "imported", record))
    }

    pub(super) fn attach_to_existing(
        &self,
        store: &mut super::super::model::CatalogStore,
        target_id: &kiln_types::ContentId,
        endpoint: kiln_ci_core::repository_catalog::RemoteEndpoint,
        label_override: Option<String>,
        fleet: Option<&crate::fleet::Client>,
    ) -> Result<kiln_ci_core::repository_catalog::RepositoryRecord, (u16, &'static str, String)>
    {
        if let Some(record) = store.records.iter_mut().find(|r| &r.identity == target_id) {
            if let Err(diag) =
                kiln_ci_core::repository_catalog::attach_remote_to_record(record, endpoint)
            {
                let status = super::codec::map_diagnostic_status(&diag.code);
                return Err((status, super::codec::static_code(&diag.code), diag.message));
            }
            if record.label.is_none() && label_override.is_some() {
                record.label = label_override;
            }
            record.admission.catalog_imported = true;
            return Ok(record.clone());
        }
        if store.records.len() >= kiln_ci_core::repository_catalog::MAX_CATALOG_REPOS {
            return Err((
                409,
                "catalog_limit_exceeded",
                "repository catalog has reached MAX_CATALOG_REPOS".to_owned(),
            ));
        }
        let discovered = self.observe_without_store(fleet);
        let reconciled =
            kiln_ci_core::repository_catalog::reconcile_catalog(&[], &discovered.all_copies);
        let Some(mut promoted) = reconciled.into_iter().find(|r| &r.identity == target_id) else {
            return Err((
                404,
                "repository_not_found",
                "target repository not found in catalog or observed copies".to_owned(),
            ));
        };
        if let Err(diag) =
            kiln_ci_core::repository_catalog::attach_remote_to_record(&mut promoted, endpoint)
        {
            let status = super::codec::map_diagnostic_status(&diag.code);
            return Err((status, super::codec::static_code(&diag.code), diag.message));
        }
        if promoted.label.is_none() && label_override.is_some() {
            promoted.label = label_override;
        }
        promoted.admission.catalog_imported = true;
        promoted.local_copies.clear();
        store.records.push(promoted.clone());
        Ok(promoted)
    }

    pub(super) fn reconcile_single_record(
        &self,
        records: &[kiln_ci_core::repository_catalog::RepositoryRecord],
        target: &kiln_ci_core::repository_catalog::RepositoryRecord,
        fleet: Option<&crate::fleet::Client>,
    ) -> Result<kiln_ci_core::repository_catalog::RepositoryRecord, ()> {
        let obs = self.observe_without_store(fleet);
        let mut reconciled =
            kiln_ci_core::repository_catalog::reconcile_catalog(records, &obs.all_copies);
        super::super::gather::enrich_admissions(&mut reconciled, &obs);
        reconciled
            .into_iter()
            .find(|r| r.identity == target.identity)
            .ok_or(())
    }
}
