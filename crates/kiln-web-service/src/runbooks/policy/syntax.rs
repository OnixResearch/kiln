//! Pure identifier, target, DAG, and stored-binding validators.

const MAX_ID_BYTES: usize = 64;
const MAX_WRITE_SCOPE_BYTES: usize = 256;
const HEX64_BYTES: usize = 64;
const HEX40_BYTES: usize = 40;
const MAX_DISPLAY_TEXT_BYTES: usize = 256;
const MAX_DESCRIPTION_BYTES: usize = 512;
const MAX_LATTICE_LABEL_BYTES: usize = 128;
const MAX_PRINCIPAL_BYTES: usize = 256;
const MAX_REPOSITORY_BYTES: usize = 256;
const MAX_REFERENCE_BYTES: usize = 1024;
const MAX_TARGET_BYTES: usize = 1280;

pub fn valid_runbook_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && id.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn valid_param_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_ID_BYTES
        && name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

pub fn valid_param_env_key(key: &str) -> bool {
    let Some(suffix) = key.strip_prefix(super::super::spec::PARAM_ENV_PREFIX) else {
        return false;
    };
    key.len() <= MAX_ID_BYTES
        && !suffix.is_empty()
        && suffix
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

pub fn valid_write_scope_path(path: &str) -> bool {
    path == "."
        || (!path.is_empty()
            && path.len() <= MAX_WRITE_SCOPE_BYTES
            && path.bytes().all(|b| b.is_ascii_graphic())
            && kiln_ci_core::paths::canonical(path))
}

pub fn valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
        && path.split('/').all(|component| {
            !component.is_empty() && component != ".." && !component.starts_with('-')
        })
}

pub fn is_hex64(value: &str) -> bool {
    value.len() == HEX64_BYTES
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn is_hex40(value: &str) -> bool {
    value.len() == HEX40_BYTES
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn valid_display_text(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_DISPLAY_TEXT_BYTES
        && !value.trim().is_empty()
        && !value.bytes().any(|b| b.is_ascii_control())
}

pub(super) fn valid_description_text(value: &str) -> bool {
    value.len() <= MAX_DESCRIPTION_BYTES && !value.bytes().any(|b| b.is_ascii_control())
}

pub(super) fn valid_lattice_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_LATTICE_LABEL_BYTES
        && value.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b':' | b'-')
        })
}

pub(super) fn valid_enum_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_ID_BYTES
        && token
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && token.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

pub(super) fn valid_principal(principal: &str) -> bool {
    !principal.is_empty()
        && principal.len() <= MAX_PRINCIPAL_BYTES
        && !principal
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || b == b'*')
}

pub(super) fn valid_repository_name(repo: &str) -> bool {
    !repo.is_empty()
        && repo.len() <= MAX_REPOSITORY_BYTES
        && !repo
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || b == b'*' || b == b'@')
}

pub(super) fn valid_reference(reference: &str) -> bool {
    !reference.is_empty()
        && reference.len() <= MAX_REFERENCE_BYTES
        && !reference.starts_with('-')
        && !reference
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
}

pub(super) fn is_dag(
    nodes: &[kiln_adapter_github::profile::ConfigNode],
    edges: &[kiln_adapter_github::profile::ConfigEdge],
) -> bool {
    if nodes.len() > super::super::spec::MAX_NODES || edges.len() > super::super::spec::MAX_EDGES {
        return false;
    }
    let mut in_degree: std::collections::BTreeMap<&str, usize> =
        nodes.iter().map(|node| (node.id.as_str(), 0)).collect();
    let mut adjacency: std::collections::BTreeMap<&str, Vec<&str>> =
        std::collections::BTreeMap::new();
    for edge in edges {
        if !register_dag_edge(edge, &mut in_degree, &mut adjacency) {
            return false;
        }
    }
    drain_dag_ready(nodes.len(), &mut in_degree, &adjacency)
}

fn register_dag_edge<'a>(
    edge: &'a kiln_adapter_github::profile::ConfigEdge,
    in_degree: &mut std::collections::BTreeMap<&'a str, usize>,
    adjacency: &mut std::collections::BTreeMap<&'a str, Vec<&'a str>>,
) -> bool {
    if edge.source == edge.target
        || !in_degree.contains_key(edge.source.as_str())
        || !in_degree.contains_key(edge.target.as_str())
    {
        return false;
    }
    if let Some(count) = in_degree.get_mut(edge.target.as_str()) {
        *count += 1;
    }
    let targets = match adjacency.entry(edge.source.as_str()) {
        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::btree_map::Entry::Vacant(entry) => entry.insert(Vec::new()),
    };
    targets.push(edge.target.as_str());
    true
}

fn drain_dag_ready<'a>(
    node_count: usize,
    in_degree: &mut std::collections::BTreeMap<&'a str, usize>,
    adjacency: &std::collections::BTreeMap<&'a str, Vec<&'a str>>,
) -> bool {
    let mut ready = Vec::with_capacity(node_count);
    for (id, deg) in in_degree.iter() {
        if *deg == 0 && ready.len() < node_count {
            ready.push(*id);
        }
    }
    let mut visited = 0usize;
    for _ in 0..node_count {
        let Some(node) = ready.pop() else {
            break;
        };
        visited += 1;
        let Some(targets) = adjacency.get(node) else {
            continue;
        };
        for target in targets {
            let Some(deg) = in_degree.get_mut(target) else {
                continue;
            };
            *deg -= 1;
            if *deg == 0 && ready.len() < node_count {
                ready.push(*target);
            }
        }
    }
    visited == node_count
}

pub fn parse_target(raw: &str) -> Result<(&str, &str), &'static str> {
    if raw.is_empty()
        || raw.len() > MAX_TARGET_BYTES
        || raw
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err("runbook_target_invalid");
    }
    let Some((repo, reference)) = raw.split_once('@') else {
        return Err("runbook_target_invalid");
    };
    if repo.is_empty()
        || repo.len() > MAX_REPOSITORY_BYTES
        || reference.is_empty()
        || reference.len() > MAX_REFERENCE_BYTES
        || reference.contains('@')
        || reference.starts_with('-')
        || reference.contains("..")
    {
        return Err("runbook_target_invalid");
    }
    Ok((repo, reference))
}

pub fn resolve_target_rule<'a>(
    runbook: &'a super::super::spec::RunbookDefinition,
    repo: &str,
) -> Option<&'a super::super::spec::RunbookTarget> {
    runbook
        .allowed_targets
        .iter()
        .find(|target| target.repository == repo || target.project_id == repo)
}

pub fn validate_stored_binding(
    binding: &super::super::spec::RunbookRunBinding,
) -> Result<(), String> {
    if !valid_runbook_id(&binding.runbook_id)
        || !is_hex64(&binding.lattice_bundle_identity)
        || !is_hex64(&binding.lattice_workflow_revision)
        || !is_hex64(&binding.params_identity)
        || !valid_lattice_label(&binding.lattice_workflow_name)
        || binding
            .lattice_bundle_id
            .as_deref()
            .is_some_and(|id| !valid_runbook_id(id))
    {
        return Err("stored runbook binding identity rejected".into());
    }
    for (node, envs) in &binding.env_bindings {
        if !valid_lattice_label(node) {
            return Err("stored runbook binding node rejected".into());
        }
        for (key, value) in envs {
            if !valid_param_env_key(key)
                || value.len() > super::super::spec::MAX_PARAM_ENV_VALUE_BYTES
                || value.contains('\0')
            {
                return Err("stored runbook binding env rejected".into());
            }
        }
    }
    Ok(())
}

pub fn match_project<'a>(
    service: &'a crate::profile::ServiceProfile,
    project_id: &str,
) -> Option<&'a crate::profile::ProjectProfile> {
    service
        .projects
        .iter()
        .find(|project| project.id == project_id)
}
