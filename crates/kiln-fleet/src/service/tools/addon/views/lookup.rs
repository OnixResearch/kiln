//! Static and parameterized `kiln-fleet://...` URI resolution.

pub(super) fn match_uri(uri: &str) -> Option<super::super::ResolvedResource> {
    if let Some(path) = static_json_path(uri) {
        return Some(super::super::ResolvedResource::Json {
            path: path.to_owned(),
        });
    }
    if uri == "kiln-fleet://metrics" {
        return Some(super::super::ResolvedResource::Text {
            path: "/v1/metrics".to_owned(),
            mime_type: "text/plain",
        });
    }
    let rest = uri.strip_prefix("kiln-fleet://")?;
    let segs: Vec<&str> = rest.split('/').collect();
    match_swarm_slurm_attempt(&segs).or_else(|| match_machine_cairn_placement(&segs))
}

fn static_json_path(uri: &str) -> Option<&'static str> {
    match uri {
        "kiln-fleet://health" => Some("/v1/health"),
        "kiln-fleet://version" => Some("/v1/version"),
        "kiln-fleet://snapshot" => Some("/v1/snapshot"),
        "kiln-fleet://whoami" => Some("/v1/whoami"),
        "kiln-fleet://machines" => Some("/v1/machines"),
        "kiln-fleet://drift" => Some("/v1/machines/drift"),
        "kiln-fleet://repositories" => Some("/v1/repositories"),
        "kiln-fleet://claims" => Some("/v1/claims"),
        "kiln-fleet://work" => Some("/v1/work"),
        "kiln-fleet://attempts" => Some("/v1/attempts"),
        "kiln-fleet://decisions" => Some("/v1/decisions"),
        "kiln-fleet://dispatch" => Some("/v1/dispatch/status"),
        "kiln-fleet://disruption-budgets" => Some("/v1/disruption-budgets"),
        "kiln-fleet://finalizers" => Some("/v1/finalizers"),
        "kiln-fleet://reconcile-plan" => Some("/v1/reconcile/plan"),
        "kiln-fleet://swarms" => Some("/v1/swarms"),
        "kiln-fleet://merge-train" => Some("/v1/merge-train/status"),
        "kiln-fleet://projects" => Some("/v1/projects"),
        "kiln-fleet://windows" => Some("/v1/windows"),
        "kiln-fleet://presence" => Some("/v1/presence"),
        "kiln-fleet://fairness" => Some("/v1/fairness"),
        "kiln-fleet://slurm" => Some("/v1/slurm/status"),
        "kiln-fleet://hc-connections" => Some("/v1/hc/connections"),
        "kiln-fleet://tokens" => Some("/v1/tokens"),
        "kiln-fleet://approvals" => Some("/v1/approvals"),
        "kiln-fleet://placement/capabilities" => Some("/v1/placement/capabilities"),
        "kiln-fleet://placement/guest-move" => Some("/v1/placement/guest-move"),
        _ => None,
    }
}

fn match_swarm_slurm_attempt(segs: &[&str]) -> Option<super::super::ResolvedResource> {
    match segs {
        ["swarms", id] => {
            let id = super::super::check::hex_identity(id, "swarm").ok()?;
            Some(super::super::ResolvedResource::Json {
                path: format!("/v1/swarms/{id}"),
            })
        }
        ["swarms", id, "board"] => {
            let id = super::super::check::hex_identity(id, "swarm").ok()?;
            Some(super::super::ResolvedResource::Json {
                path: format!("/v1/swarms/{id}/board"),
            })
        }
        ["swarms", id, "graph"] => {
            let id = super::super::check::hex_identity(id, "swarm").ok()?;
            Some(super::super::ResolvedResource::Json {
                path: format!("/v1/swarms/{id}/graph"),
            })
        }
        ["slurm", "jobs", id] => {
            let id = super::super::check::valid_slurm_job_id(id).ok()?;
            Some(super::super::ResolvedResource::Json {
                path: format!("/v1/slurm/jobs/{id}"),
            })
        }
        ["attempts", id, "pane"] => {
            let id = super::super::check::hex_identity(id, "attempt").ok()?;
            Some(super::super::ResolvedResource::Json {
                path: format!("/v1/attempts/{id}/pane"),
            })
        }
        _ => None,
    }
}

fn match_machine_cairn_placement(segs: &[&str]) -> Option<super::super::ResolvedResource> {
    match segs {
        ["machines", name, "windows"] => {
            let name = super::super::check::valid_machine(name).ok()?;
            Some(super::super::ResolvedResource::Json {
                path: format!("/v1/machines/{name}/windows"),
            })
        }
        ["machines", name, "windows", pane, "control"] => {
            let name = super::super::check::valid_machine(name).ok()?;
            let pane = super::super::check::valid_pane(pane).ok()?;
            Some(super::super::ResolvedResource::Json {
                path: format!("/v1/machines/{name}/windows/{pane}/control"),
            })
        }
        ["cairn", repo, "changes"] => {
            let decoded = super::super::check::decode_percent(repo).ok()?;
            Some(super::super::ResolvedResource::Json {
                path: super::super::check::append_query(
                    "/v1/cairn/changes",
                    &[("repository", decoded)],
                ),
            })
        }
        ["cairn", repo, "changes", change_id] => {
            let decoded = super::super::check::decode_percent(repo).ok()?;
            Some(super::super::ResolvedResource::Json {
                path: super::super::check::append_query(
                    "/v1/cairn/detail",
                    &[("repository", decoded), ("change", (*change_id).to_owned())],
                ),
            })
        }
        ["placement", "split", id] => {
            let id = super::super::check::hex_identity(id, "placement").ok()?;
            Some(super::super::ResolvedResource::Json {
                path: format!("/v1/placement/split/{id}"),
            })
        }
        ["placement", "move", id] => {
            let id = super::super::check::hex_identity(id, "move_id").ok()?;
            Some(super::super::ResolvedResource::Json {
                path: format!("/v1/placement/move/{id}"),
            })
        }
        ["placement", "guest-move", id] => {
            let id = super::super::check::hex_identity(id, "move_id").ok()?;
            Some(super::super::ResolvedResource::Json {
                path: format!("/v1/placement/guest-move/{id}"),
            })
        }
        _ => None,
    }
}
