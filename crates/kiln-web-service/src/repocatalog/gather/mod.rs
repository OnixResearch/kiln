mod nodes;

impl super::CatalogService {
    pub(super) fn build_catalog_snapshot(
        &self,
        fleet: Option<&crate::fleet::Client>,
    ) -> Result<super::RepositoriesResponse, (u16, &'static str, String)> {
        let now_ms = crate::host::wall_ms();
        let store = {
            let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
            self.load_store()
                .map_err(|msg| (503_u16, "catalog_store_unavailable", msg))?
        };
        let obs = self.observe_without_store(fleet);
        let mut repositories =
            kiln_ci_core::repository_catalog::reconcile_catalog(&store.records, &obs.all_copies);
        enrich_admissions(&mut repositories, &obs);

        let host_list = nodes::build_host_census(
            &self.coordinator_machine,
            now_ms,
            &obs.local,
            &obs.fleet,
            &obs.all_copies,
        );
        let summary = nodes::summarize_repositories(&repositories);
        let non_claims = catalog_non_claims(&repositories);
        let is_truncated = obs.local.truncated
            || obs.fleet.truncated
            || store.records.len() >= kiln_ci_core::repository_catalog::MAX_CATALOG_REPOS;
        let sources = self.build_sources_status(store.records.len(), obs);
        Ok(super::RepositoriesResponse {
            schema: super::REPOSITORIES_SCHEMA,
            generated_at_ms: now_ms,
            repositories,
            hosts: host_list,
            summary,
            sources,
            bounded: true,
            truncated: is_truncated,
            non_claims,
        })
    }

    fn build_sources_status(
        &self,
        record_count: usize,
        obs: super::model::CombinedObservation,
    ) -> super::CatalogSourcesStatus {
        let is_local_configured =
            !self.projects.is_empty() || !self.sources.is_empty() || !self.scan_roots.is_empty();
        let scan_root_strings: Vec<String> = self
            .scan_roots
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        super::CatalogSourcesStatus {
            catalog: super::SourceHealthStatus {
                configured: true,
                available: true,
                count: record_count,
                roots: None,
                error: None,
            },
            local_scan: super::SourceHealthStatus {
                configured: is_local_configured,
                available: obs.local.error.is_none(),
                count: obs.local.copies.len(),
                roots: (!scan_root_strings.is_empty()).then_some(scan_root_strings),
                error: obs.local.error,
            },
            fleet: super::SourceHealthStatus {
                configured: obs.fleet.configured,
                available: obs.fleet.available,
                count: obs.fleet.copies.len(),
                roots: None,
                error: obs.fleet.error,
            },
        }
    }

    pub(super) fn observe_without_store(
        &self,
        fleet: Option<&crate::fleet::Client>,
    ) -> super::model::CombinedObservation {
        let now_ms = crate::host::wall_ms();
        let local = super::walk::observe_local_checkouts(
            &self.coordinator_machine,
            &self.projects,
            &self.sources,
            &self.scan_roots,
            now_ms,
        );
        let fleet_obs = observe_fleet_repositories(fleet);
        let (all_copies, fleet_keys) =
            merge_local_and_fleet_copies(&local.copies, &fleet_obs.copies);
        super::model::CombinedObservation {
            local,
            fleet: fleet_obs,
            all_copies,
            fleet_keys,
        }
    }
}

fn catalog_non_claims(
    repositories: &[kiln_ci_core::repository_catalog::RepositoryRecord],
) -> Vec<String> {
    let has_radicle = repositories.iter().any(|r| {
        r.canonical
            .as_ref()
            .is_some_and(|c| c.provider == kiln_ci_core::repository_catalog::RemoteProvider::Radicle)
            || r.remotes
                .iter()
                .any(|ep| ep.provider == kiln_ci_core::repository_catalog::RemoteProvider::Radicle)
    });
    if has_radicle {
        kiln_ci_core::repository_catalog::default_non_claims(true)
    } else {
        super::CATALOG_NON_CLAIMS
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    }
}

fn empty_fleet_observation(
    is_configured: bool,
    error: Option<String>,
) -> super::model::FleetObservation {
    super::model::FleetObservation {
        configured: is_configured,
        available: false,
        hosts: Vec::new(),
        copies: Vec::new(),
        observed_at_ms: None,
        truncated: false,
        error,
    }
}

fn observe_fleet_repositories(
    fleet: Option<&crate::fleet::Client>,
) -> super::model::FleetObservation {
    let Some(client) = fleet else {
        return empty_fleet_observation(false, None);
    };
    let Ok(reply) = client.call("GET", "/v1/repositories", None) else {
        return empty_fleet_observation(true, Some("fleet coordinator unreachable".to_owned()));
    };
    if !(200..300).contains(&reply.status) {
        return empty_fleet_observation(
            true,
            Some(format!(
                "fleet repository census returned HTTP {}",
                reply.status
            )),
        );
    }
    let Ok(payload) = serde_json::from_slice::<super::model::FleetRepositoriesPayload>(&reply.body)
    else {
        return empty_fleet_observation(
            true,
            Some("fleet repository census response was malformed".to_owned()),
        );
    };
    let mut valid_copies = Vec::with_capacity(payload.copies.len());
    for copy in payload.copies {
        if kiln_ci_core::repository_catalog::validate_local_copy(&copy).is_ok() {
            valid_copies.push(copy);
        }
    }
    let _schema = payload.schema;
    super::model::FleetObservation {
        configured: true,
        available: true,
        hosts: payload.hosts,
        copies: valid_copies,
        observed_at_ms: payload.observed_at_ms,
        truncated: payload.truncated,
        error: None,
    }
}

fn merge_local_and_fleet_copies(
    local: &[kiln_ci_core::repository_catalog::FleetLocalCopy],
    fleet: &[kiln_ci_core::repository_catalog::FleetLocalCopy],
) -> (
    Vec<kiln_ci_core::repository_catalog::FleetLocalCopy>,
    std::collections::BTreeSet<(String, String)>,
) {
    let mut merged: std::collections::BTreeMap<
        (String, String),
        kiln_ci_core::repository_catalog::FleetLocalCopy,
    > = std::collections::BTreeMap::new();
    let mut fleet_keys = std::collections::BTreeSet::new();
    let cap = fleet.len().saturating_add(local.len());
    for copy in fleet.iter().take(cap) {
        let key = (copy.machine.clone(), copy.path.clone());
        fleet_keys.insert(key.clone());
        if merged.len() < cap {
            merged.insert(key, copy.clone());
        }
    }
    for copy in local.iter().take(cap) {
        if merged.len() >= cap {
            break;
        }
        let key = (copy.machine.clone(), copy.path.clone());
        let is_preserved_available = merged.get(&key).is_some_and(|existing| {
            existing.health == kiln_ci_core::repository_catalog::CopyHealth::Available
                && copy.health == kiln_ci_core::repository_catalog::CopyHealth::Unavailable
        });
        if !is_preserved_available {
            merged.insert(key, copy.clone());
        }
    }
    (merged.into_values().collect(), fleet_keys)
}

pub(super) fn enrich_admissions(
    records: &mut [kiln_ci_core::repository_catalog::RepositoryRecord],
    obs: &super::model::CombinedObservation,
) {
    for record in records {
        for copy in &record.local_copies {
            if obs.local.ci_paths.contains(&copy.path) {
                record.admission.ci_configured = true;
            }
            if obs.local.source_paths.contains(&copy.path) {
                record.admission.source_configured = true;
            }
            if obs
                .fleet_keys
                .contains(&(copy.machine.clone(), copy.path.clone()))
            {
                record.admission.fleet_enrolled = true;
            }
        }
    }
}
