//! Pure-ish claim request planning: scope parsing, file snapping, and lease selection.

/// Planned outcome of one `POST /v1/claims` body before the store is touched.
pub(in crate::gateway) enum ClaimTarget {
    /// Every requested file is generated or shared-append; no exclusive lock is needed.
    SharedOnly {
        repo: String,
        shared_paths: Vec<String>,
        generated_paths: Vec<String>,
    },
    /// Exclusive scopes to acquire atomically.
    Scopes(ScopeSet),
}

/// Exclusive scopes plus the repository context used for teaching conflicts.
pub(in crate::gateway) struct ScopeSet {
    pub(in crate::gateway) scopes: Vec<kiln_fleet_core::FleetScope>,
    pub(in crate::gateway) repo: Option<String>,
    pub(in crate::gateway) units: super::manifest::RepoUnits,
    pub(in crate::gateway) shared_paths: Vec<String>,
    pub(in crate::gateway) generated_paths: Vec<String>,
}

fn bad_request(code: &str, message: impl Into<String>) -> crate::gateway::core::ReplyErr {
    crate::gateway::core::err_reply(400, code, message.into())
}

impl crate::gateway::core::Service {
    /// Turn the request body into a [`ClaimTarget`].
    pub(in crate::gateway::leases) fn plan_claim(
        &self,
        body: &crate::gateway::leases::input::ClaimBody,
    ) -> Result<ClaimTarget, crate::gateway::core::ReplyErr> {
        let mut scopes = parse_scope_texts(body)?;
        let files = body.files.as_deref().unwrap_or_default();
        if files.len() > kiln_fleet_core::MAX_TOUCHED_PATHS_PER_CLAIM {
            return Err(bad_request(
                "fleet_claim_files",
                format!(
                    "files must list at most {} paths",
                    kiln_fleet_core::MAX_TOUCHED_PATHS_PER_CLAIM
                ),
            ));
        }
        let repo = resolve_repo(body.repo.as_deref(), &scopes)?;
        if repo.is_none() && !files.is_empty() {
            return Err(bad_request(
                "fleet_claim_repo",
                "files require repo=<owner>/<repo> or a repository scope",
            ));
        }
        let units = repo.as_deref().map_or_else(
            || super::manifest::resolve_units(None),
            |name| self.repo_units(name),
        );
        let (mut shared_paths, mut generated_paths) = (Vec::new(), Vec::new());
        if let Some(name) = repo.as_deref().filter(|_| !files.is_empty()) {
            let snapped =
                kiln_fleet_core::snap_paths_to_units(units.manifest.as_ref(), name, files)
                    .map_err(|error| bad_request(&error.code, error.message))?;
            for scope in snapped.exclusive_scopes {
                if !scopes.contains(&scope) {
                    scopes.push(scope);
                }
            }
            shared_paths = snapped.shared_paths;
            generated_paths = snapped.generated_paths;
        }
        if scopes.is_empty() {
            return match repo {
                Some(repo) if !files.is_empty() => Ok(ClaimTarget::SharedOnly {
                    repo,
                    shared_paths,
                    generated_paths,
                }),
                _ => Err(bad_request(
                    "fleet_claim_scopes",
                    "one of scope, scopes or files is required",
                )),
            };
        }
        Ok(ClaimTarget::Scopes(ScopeSet {
            scopes,
            repo,
            units,
            shared_paths,
            generated_paths,
        }))
    }

    /// Shortest lease admitted by every scope of the set.
    pub(in crate::gateway) fn lease_ms_for_set(
        &self,
        scopes: &[kiln_fleet_core::FleetScope],
        minutes: Option<u64>,
    ) -> Result<u64, crate::gateway::core::ReplyErr> {
        let mut lease_ms = None::<u64>;
        for scope in scopes {
            let candidate = self.lease_ms_for(scope, minutes)?;
            lease_ms = Some(lease_ms.map_or(candidate, |current| current.min(candidate)));
        }
        lease_ms.ok_or_else(|| bad_request("fleet_claim_scopes", "claim set has no scopes"))
    }
}

fn parse_scope_texts(
    body: &crate::gateway::leases::input::ClaimBody,
) -> Result<Vec<kiln_fleet_core::FleetScope>, crate::gateway::core::ReplyErr> {
    let listed = body.scopes.as_deref().unwrap_or_default();
    if listed.len() > kiln_fleet_core::MAX_SCOPES_PER_CLAIM {
        return Err(bad_request(
            "fleet_claim_scopes",
            format!(
                "scopes must list at most {} entries",
                kiln_fleet_core::MAX_SCOPES_PER_CLAIM
            ),
        ));
    }
    let mut scopes = Vec::with_capacity(listed.len().saturating_add(1));
    for text in body.scope.iter().chain(listed) {
        let scope = kiln_fleet_core::parse_scope_text(text)
            .map_err(|error| bad_request(&error.code, error.message))?;
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    Ok(scopes)
}

/// Repository named by the body or by the first repository scope.
fn resolve_repo(
    declared: Option<&str>,
    scopes: &[kiln_fleet_core::FleetScope],
) -> Result<Option<String>, crate::gateway::core::ReplyErr> {
    if let Some(raw) = declared {
        let scope = kiln_fleet_core::parse_scope(raw, kiln_fleet_core::WHOLE_REPOSITORY_PATH)
            .map_err(|error| bad_request(&error.code, error.message))?;
        if !matches!(scope.target, kiln_fleet_core::FleetTarget::Repository(_)) {
            return Err(bad_request(
                "fleet_claim_repo",
                "repo must name <owner>/<repo>",
            ));
        }
        return Ok(Some(scope.target_text().to_owned()));
    }
    Ok(scopes
        .iter()
        .find(|scope| matches!(scope.target, kiln_fleet_core::FleetTarget::Repository(_)))
        .map(|scope| scope.target_text().to_owned()))
}
