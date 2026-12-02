//! Repository claim-unit manifests: checkout lookup, `.cairn/claim-units.ncl`
//! loading, concrete unit expansion, and `GET /v1/claims/units`.

/// Repo-relative location of the claim-unit manifest inside a checkout.
const MANIFEST_DIR: &str = ".cairn";
const MANIFEST_FILE: &str = "claim-units.ncl";
/// Upper bound on concrete units expanded from manifest or heuristic patterns.
pub(in crate::gateway) const MAX_REPO_UNITS: usize = 256;
/// Wildcard characters recognised in one unit pattern segment.
const GLOB_CHARS: [char; 2] = ['*', '?'];

/// Where the unit boundaries of one repository came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gateway) enum UnitSource {
    Manifest,
    Heuristic,
}

impl UnitSource {
    pub(in crate::gateway) const fn label(self) -> &'static str {
        match self {
            Self::Manifest => "manifest",
            Self::Heuristic => "heuristic",
        }
    }
}

/// Resolved claim-unit boundaries for one repository.
#[derive(Clone, Debug)]
pub(in crate::gateway) struct RepoUnits {
    pub(in crate::gateway) manifest: Option<kiln_fleet_core::ClaimUnitManifest>,
    pub(in crate::gateway) source: UnitSource,
    /// Concrete units (patterns expanded against the checkout when known).
    pub(in crate::gateway) units: Vec<String>,
}

impl RepoUnits {
    /// Units the core uses to refuse an unforced whole-repository claim.
    pub(in crate::gateway) fn known_units(&self) -> Vec<String> {
        self.units
            .iter()
            .filter(|unit| !unit.contains(GLOB_CHARS))
            .cloned()
            .collect()
    }
}

impl crate::gateway::core::Service {
    /// Local checkout of an enrolled repository, matched case-insensitively.
    pub(in crate::gateway) fn repo_checkout(&self, repo: &str) -> Option<std::path::PathBuf> {
        self.projects
            .list()
            .ok()?
            .into_iter()
            .find(|project| project.repository.eq_ignore_ascii_case(repo))
            .and_then(|project| project.checkout)
    }

    /// Resolve the claim-unit boundaries of `repo`.
    pub(in crate::gateway) fn repo_units(&self, repo: &str) -> RepoUnits {
        resolve_units(self.repo_checkout(repo).as_deref())
    }

    // r[impl kiln.fleet.claims]
    pub(in crate::gateway) fn claim_units(
        &self,
        query: Option<&str>,
    ) -> crate::gateway::core::Handled {
        let repo = query
            .unwrap_or_default()
            .split('&')
            .find_map(|pair| match pair.split_once('=') {
                Some(("repo" | "repository", value)) => Some(value),
                _ => None,
            })
            .ok_or_else(|| {
                crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "repo=<owner>/<repo> is required",
                )
            })?;
        let scope = kiln_fleet_core::parse_scope(repo, kiln_fleet_core::WHOLE_REPOSITORY_PATH)
            .map_err(|error| crate::gateway::core::err_reply(400, &error.code, error.message))?;
        let canonical = scope.target_text().to_owned();
        let resolved = self.repo_units(&canonical);
        let manifest = resolved.manifest.clone().unwrap_or_default();
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "repo": canonical,
                "units": resolved.units,
                "patterns": manifest.units,
                "generated": manifest.generated,
                "shared_append": manifest.shared_append,
                "source": resolved.source.label(),
            }),
        ))
    }
}

/// Resolve units from an optional checkout: the manifest when present, else heuristics.
pub(in crate::gateway) fn resolve_units(checkout: Option<&std::path::Path>) -> RepoUnits {
    let manifest = checkout.and_then(read_units_file);
    let (source, patterns) = manifest.as_ref().map_or_else(
        || (UnitSource::Heuristic, heuristic_patterns(checkout)),
        |found| (UnitSource::Manifest, found.units.clone()),
    );
    let units = checkout.map_or_else(|| patterns.clone(), |root| expand_patterns(root, &patterns));
    RepoUnits {
        manifest,
        source,
        units,
    }
}

fn read_units_file(checkout: &std::path::Path) -> Option<kiln_fleet_core::ClaimUnitManifest> {
    let text = std::fs::read_to_string(checkout.join(MANIFEST_DIR).join(MANIFEST_FILE)).ok()?;
    Some(crate::service::cmd::parse_claim_unit_manifest(&text))
}

fn heuristic_patterns(checkout: Option<&std::path::Path>) -> Vec<String> {
    kiln_fleet_core::DEFAULT_TWO_SEGMENT_PREFIXES
        .iter()
        .filter(|prefix| checkout.is_none_or(|root| root.join(prefix).is_dir()))
        .map(|prefix| format!("{prefix}/*"))
        .collect()
}

/// Expand unit patterns into concrete repo-relative directories under `root`.
fn expand_patterns(root: &std::path::Path, patterns: &[String]) -> Vec<String> {
    let mut units = std::collections::BTreeSet::new();
    for pattern in patterns {
        let mut frontier = vec![String::new()];
        for segment in kiln_fleet_core::normalize_repo_path(pattern).split('/') {
            frontier = expand_segment(root, &frontier, segment);
        }
        for unit in frontier.into_iter().filter(|unit| !unit.is_empty()) {
            if units.len() >= MAX_REPO_UNITS {
                return units.into_iter().collect();
            }
            units.insert(unit);
        }
    }
    units.into_iter().collect()
}

fn expand_segment(root: &std::path::Path, frontier: &[String], segment: &str) -> Vec<String> {
    let join = |base: &str, name: &str| {
        if base.is_empty() {
            name.to_owned()
        } else {
            format!("{base}/{name}")
        }
    };
    let mut next = Vec::with_capacity(frontier.len().min(MAX_REPO_UNITS));
    for base in frontier {
        if next.len() >= MAX_REPO_UNITS {
            break;
        }
        if !segment.contains(GLOB_CHARS) {
            let candidate = join(base, segment);
            if root.join(&candidate).exists() {
                next.push(candidate);
            }
            continue;
        }
        let Ok(entries) = std::fs::read_dir(root.join(base)) else {
            continue;
        };
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| kiln_fleet_core::glob_matches_path(segment, name))
            .collect();
        names.sort();
        let remaining = MAX_REPO_UNITS.saturating_sub(next.len());
        next.extend(names.iter().take(remaining).map(|name| join(base, name)));
    }
    next
}
