pub const DEPENDENCY_ISSUE_DUPLICATE: &str = "change_dependency.duplicate_dependency";
pub const DEPENDENCY_ISSUE_UNKNOWN: &str = "change_dependency.unknown_dependency";
pub const DEPENDENCY_ISSUE_SELF: &str = "change_dependency.self_dependency";
pub const DEPENDENCY_ISSUE_CYCLE: &str = "change_dependency.cycle";
pub const DEPENDENCY_ISSUE_INVALID_TYPE: &str =
    "change_dependency.metadata.depends_on.invalid_type";
pub const DEPENDENCY_ISSUE_INVALID_ITEM: &str =
    "change_dependency.metadata.depends_on.invalid_item";
pub const DEPENDENCY_ISSUE_EMPTY_ID: &str = "change_dependency.metadata.depends_on.empty_id";
pub const DEPENDENCY_ISSUE_INVALID_ID: &str = "change_dependency.metadata.depends_on.invalid_id";
pub const EXTERNAL_DEPENDENCY_ISSUE_INVALID_TYPE: &str =
    "change_dependency.metadata.external_depends_on.invalid_type";
pub const EXTERNAL_DEPENDENCY_ISSUE_INVALID_ITEM: &str =
    "change_dependency.metadata.external_depends_on.invalid_item";
pub const EXTERNAL_DEPENDENCY_ISSUE_EMPTY_ID: &str =
    "change_dependency.metadata.external_depends_on.empty_id";
pub const EXTERNAL_DEPENDENCY_ISSUE_INVALID_ID: &str =
    "change_dependency.metadata.external_depends_on.invalid_id";
pub const EXTERNAL_DEPENDENCY_ISSUE_DUPLICATE: &str =
    "change_dependency.external_duplicate_dependency";
pub const DEPENDENCY_ISSUE_METADATA_INVALID: &str = "change_dependency.metadata.invalid";
pub const DEPENDENCY_ISSUE_ACTIVE_ARCHIVE_CONFLICT: &str =
    "change_dependency.active_archive_conflict";
pub const DEPENDENCY_BLOCKER_UNSATISFIED: &str = "change_dependency.unsatisfied_dependency";
pub const EXTERNAL_DEPENDENCY_BLOCKER_UNSATISFIED: &str =
    "change_dependency.unsatisfied_external_dependency";
pub const DEPENDENCY_EDIT_ISSUE_CHANGE_UNKNOWN: &str = "change_dependency.authoring.unknown_change";
pub const DEPENDENCY_EDIT_ISSUE_METADATA_INVALID: &str =
    "change_dependency.authoring.invalid_metadata";
pub const DEPENDENCY_EDIT_ISSUE_NOT_DECLARED: &str = "change_dependency.authoring.not_declared";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeDependencyEditAction {
    Add,
    Remove,
}

impl ChangeDependencyEditAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Remove => "remove",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeDependencyEditPlan {
    pub action: ChangeDependencyEditAction,
    pub change: String,
    pub dependency: String,
    pub valid: bool,
    pub changed: bool,
    pub before: Vec<String>,
    pub after: Vec<String>,
    pub issues: Vec<ChangeDependencyIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeDependencyBlockedChange {
    pub change: String,
    pub blockers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeDependencyNextReady {
    pub ready: Option<String>,
    pub blocked: Vec<ChangeDependencyBlockedChange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalDependencyRef {
    pub owner: String,
    pub repo: String,
    pub change: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalDependencyNode {
    pub id: String,
    pub owner: String,
    pub repo: String,
    pub change: String,
    pub blocks: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalDependencyEdge {
    pub dependent: String,
    pub external_dependency: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeDependencyGraph {
    pub valid: bool,
    pub nodes: Vec<ChangeDependencyNode>,
    pub edges: Vec<ChangeDependencyEdge>,
    pub external_nodes: Vec<ExternalDependencyNode>,
    pub external_edges: Vec<ExternalDependencyEdge>,
    pub issues: Vec<ChangeDependencyIssue>,
    pub drain_order: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeDependencyNode {
    pub name: String,
    pub dependencies: Vec<String>,
    pub external_dependencies: Vec<String>,
    pub satisfied_dependencies: Vec<String>,
    pub blocked_by: Vec<String>,
    pub blocks: Vec<String>,
    pub dependency_ready: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeDependencyEdge {
    pub dependent: String,
    pub dependency: String,
    pub satisfied: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeDependencyIssue {
    pub change: String,
    pub code: String,
    pub dependency: Option<String>,
    pub message: String,
}

/// Validate and parse a cross-repo external dependency reference of the exact
/// form `<owner>/<repo>:<change-slug>`.
pub fn validate_external_dependency_ref(value: &str) -> Result<ExternalDependencyRef, String> {
    if value.is_empty() {
        return Err("external dependency must not be empty".to_string());
    }
    let Some((repo_ref, change_slug)) = value.split_once(':') else {
        return Err(
            "expected format `<owner>/<repo>:<change-slug>` (missing `:` separator)".to_string(),
        );
    };
    if change_slug.contains(':') {
        return Err(
            "expected format `<owner>/<repo>:<change-slug>` (unexpected extra `:`)".to_string(),
        );
    }
    let Some((owner, repo)) = repo_ref.split_once('/') else {
        return Err(
            "expected format `<owner>/<repo>:<change-slug>` (missing `/` separator)".to_string(),
        );
    };
    if repo.contains('/') {
        return Err(
            "expected format `<owner>/<repo>:<change-slug>` (unexpected extra `/`)".to_string(),
        );
    }
    validate_repo_segment(owner, "owner")?;
    validate_repo_segment(repo, "repo")?;
    crate::verified::lifecycle::validate_change_name(change_slug)?;
    Ok(ExternalDependencyRef {
        owner: owner.to_string(),
        repo: repo.to_string(),
        change: change_slug.to_string(),
    })
}

fn validate_repo_segment(segment: &str, label: &str) -> Result<(), String> {
    if segment.is_empty() {
        return Err(format!("external dependency {label} must not be empty"));
    }
    if segment.starts_with('.')
        || segment.ends_with('.')
        || segment.starts_with('-')
        || segment.ends_with('-')
        || segment.contains("..")
    {
        return Err(format!(
            "external dependency {label} `{segment}` has invalid leading, trailing, or repeated punctuation"
        ));
    }
    if !segment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!(
            "external dependency {label} `{segment}` may only contain ASCII letters, digits, `-`, `_`, or `.`"
        ));
    }
    Ok(())
}

struct GraphBuildContext<'a> {
    known_set: std::collections::BTreeSet<String>,
    active_set: std::collections::BTreeSet<String>,
    archived_set: std::collections::BTreeSet<String>,
    satisfied_external: &'a std::collections::BTreeSet<String>,
    nodes: std::collections::BTreeMap<String, ChangeDependencyNode>,
    edges: Vec<ChangeDependencyEdge>,
    external_nodes: std::collections::BTreeMap<String, ExternalDependencyNode>,
    external_edges: Vec<ExternalDependencyEdge>,
    topological_edges: Vec<(String, String)>,
    issues: Vec<ChangeDependencyIssue>,
}

pub fn normalized_change_dependencies(change: &crate::verified::repo::ChangeStatus) -> Vec<String> {
    let mut dependencies = change.metadata.depends_on.clone();
    dependencies.sort();
    dependencies.dedup();
    dependencies
}

pub fn plan_change_dependency_edit(
    changes: &[crate::verified::repo::ChangeStatus],
    archived_changes: &[String],
    change_name: &str,
    dependency: &str,
    action: ChangeDependencyEditAction,
) -> ChangeDependencyEditPlan {
    // r[impl cairn.change_dependency_graph.authoring_cli]
    // r[impl cairn.change_dependency_graph.authoring_cli.invalid]
    let mut issues = Vec::new();
    let Some(change) = changes
        .iter()
        .find(|candidate| candidate.name == change_name)
    else {
        issues.push(ChangeDependencyIssue {
            change: change_name.to_string(),
            code: DEPENDENCY_EDIT_ISSUE_CHANGE_UNKNOWN.to_string(),
            dependency: None,
            message: format!("change {change_name} is not active"),
        });
        return dependency_edit_plan(
            action,
            change_name,
            dependency,
            Vec::new(),
            Vec::new(),
            issues,
        );
    };

    let before = normalized_change_dependencies(change);
    for metadata_issue in &change.metadata_issues {
        issues.push(ChangeDependencyIssue {
            change: change_name.to_string(),
            code: DEPENDENCY_EDIT_ISSUE_METADATA_INVALID.to_string(),
            dependency: None,
            message: metadata_issue.clone(),
        });
    }
    if let Err(error) = crate::verified::lifecycle::validate_change_name(dependency) {
        issues.push(ChangeDependencyIssue {
            change: change_name.to_string(),
            code: DEPENDENCY_ISSUE_INVALID_ID.to_string(),
            dependency: Some(dependency.to_string()),
            message: format!("invalid dependency id {dependency}: {error}"),
        });
    }
    if dependency == change_name {
        issues.push(ChangeDependencyIssue {
            change: change_name.to_string(),
            code: DEPENDENCY_ISSUE_SELF.to_string(),
            dependency: Some(dependency.to_string()),
            message: format!("change {change_name} depends on itself"),
        });
    }

    let known_changes = known_change_names_for_status(changes, archived_changes);
    if !known_changes.contains(dependency) {
        issues.push(ChangeDependencyIssue {
            change: change_name.to_string(),
            code: DEPENDENCY_ISSUE_UNKNOWN.to_string(),
            dependency: Some(dependency.to_string()),
            message: format!("dependency {dependency} is not active or archived"),
        });
    }

    match action {
        ChangeDependencyEditAction::Add => {
            if before.iter().any(|existing| existing == dependency) {
                issues.push(ChangeDependencyIssue {
                    change: change_name.to_string(),
                    code: DEPENDENCY_ISSUE_DUPLICATE.to_string(),
                    dependency: Some(dependency.to_string()),
                    message: format!("dependency {dependency} is already declared"),
                });
            }
        }
        ChangeDependencyEditAction::Remove => {
            if !before.iter().any(|existing| existing == dependency) {
                issues.push(ChangeDependencyIssue {
                    change: change_name.to_string(),
                    code: DEPENDENCY_EDIT_ISSUE_NOT_DECLARED.to_string(),
                    dependency: Some(dependency.to_string()),
                    message: format!("dependency {dependency} is not declared"),
                });
            }
        }
    }

    let current_graph = build_change_dependency_graph(changes, archived_changes);
    issues.extend(
        current_graph
            .issues
            .into_iter()
            .filter(|issue| issue.change == change_name),
    );

    issues.sort_by(|left, right| {
        left.change
            .cmp(&right.change)
            .then(left.code.cmp(&right.code))
            .then(left.dependency.cmp(&right.dependency))
    });
    issues.dedup_by(|left, right| {
        left.change == right.change
            && left.code == right.code
            && left.dependency == right.dependency
    });
    if !issues.is_empty() {
        return dependency_edit_plan(
            action,
            change_name,
            dependency,
            before.clone(),
            before,
            issues,
        );
    }

    let after = apply_dependency_edit(&before, dependency, action);
    let candidate_changes = changes_with_dependency_update(changes, change_name, &after);
    let candidate_graph = build_change_dependency_graph(&candidate_changes, archived_changes);
    let mut candidate_issues = candidate_graph
        .issues
        .into_iter()
        .filter(|issue| issue.change == change_name)
        .collect::<Vec<_>>();
    candidate_issues.sort_by(|left, right| {
        left.change
            .cmp(&right.change)
            .then(left.code.cmp(&right.code))
            .then(left.dependency.cmp(&right.dependency))
    });
    if !candidate_issues.is_empty() {
        return dependency_edit_plan(
            action,
            change_name,
            dependency,
            before.clone(),
            before,
            candidate_issues,
        );
    }

    dependency_edit_plan(action, change_name, dependency, before, after, Vec::new())
}

pub fn change_metadata_with_dependencies(
    change: &crate::verified::repo::ChangeStatus,
    depends_on: Vec<String>,
) -> crate::verified::repo::ChangeMetadata {
    let mut dependencies = depends_on;
    dependencies.sort();
    dependencies.dedup();
    crate::verified::repo::ChangeMetadata {
        groups: change.metadata.groups.clone(),
        target_date: change.metadata.target_date.clone(),
        status: change.metadata.status.clone(),
        depends_on: dependencies,
        external_depends_on: change.metadata.external_depends_on.clone(),
        cross_repo_dependencies: change.metadata.cross_repo_dependencies.clone(),
    }
}

pub fn render_change_metadata_json(
    metadata: &crate::verified::repo::ChangeMetadata,
) -> Result<String, serde_json::Error> {
    // r[impl cairn.change_dependency_graph.authoring_cli]
    let mut object = serde_json::Map::new();
    if !metadata.groups.is_empty() {
        object.insert("groups".to_string(), serde_json::json!(metadata.groups));
    }
    if let Some(target_date) = &metadata.target_date {
        object.insert("target_date".to_string(), serde_json::json!(target_date));
    }
    if let Some(status) = &metadata.status {
        object.insert("status".to_string(), serde_json::json!(status));
    }
    if !metadata.depends_on.is_empty() {
        object.insert(
            "depends_on".to_string(),
            serde_json::json!(metadata.depends_on),
        );
    }
    if !metadata.external_depends_on.is_empty() {
        object.insert(
            "external_depends_on".to_string(),
            serde_json::json!(metadata.external_depends_on),
        );
    }
    if !metadata.cross_repo_dependencies.is_empty() {
        object.insert(
            "cross_repo_dependencies".to_string(),
            serde_json::json!(metadata.cross_repo_dependencies),
        );
    }
    let mut text = serde_json::to_string_pretty(&serde_json::Value::Object(object))?;
    text.push('\n');
    Ok(text)
}

pub fn next_ready_change(graph: &ChangeDependencyGraph) -> ChangeDependencyNextReady {
    // r[impl cairn.change_dependency_graph.next_ready]
    let ready = graph
        .drain_order
        .iter()
        .filter_map(|name| graph.node(name))
        .find(|node| node.dependency_ready)
        .map(|node| node.name.clone());
    let blocked = graph
        .nodes
        .iter()
        .filter(|node| !node.dependency_ready)
        .map(|node| ChangeDependencyBlockedChange {
            change: node.name.clone(),
            blockers: dependency_blockers_for_change(graph, &node.name),
        })
        .collect();
    ChangeDependencyNextReady { ready, blocked }
}

pub fn render_change_dependency_graph_mermaid(graph: &ChangeDependencyGraph) -> String {
    // r[impl cairn.change_dependency_graph.render_formats]
    let names = graph_render_names(graph);
    let ids = graph_node_ids(&names);
    let external_ids = external_graph_node_ids(&graph.external_nodes);
    let mut lines = vec!["flowchart TD".to_string()];
    for name in &names {
        if let Some(id) = ids.get(name) {
            lines.push(format!("  {id}[\"{}\"]", escape_graph_label(name)));
        }
    }
    for external in &graph.external_nodes {
        if let Some(id) = external_ids.get(&external.id) {
            lines.push(format!(
                "  {id}([\"external: {}\"])",
                escape_graph_label(&external.id)
            ));
        }
    }
    for edge in sorted_graph_edges(graph) {
        if let (Some(dependency_id), Some(dependent_id)) =
            (ids.get(&edge.dependency), ids.get(&edge.dependent))
        {
            let label = if edge.satisfied {
                "satisfied archived"
            } else {
                "active blocker"
            };
            lines.push(format!("  {dependency_id} -->|\"{label}\"| {dependent_id}"));
        }
    }
    for edge in sorted_external_graph_edges(graph) {
        if let (Some(external_id), Some(dependent_id)) = (
            external_ids.get(&edge.external_dependency),
            ids.get(&edge.dependent),
        ) {
            lines.push(format!(
                "  {external_id} -.->|\"external dependency\"| {dependent_id}"
            ));
        }
    }
    render_lines(lines)
}

pub fn render_change_dependency_graph_dot(graph: &ChangeDependencyGraph) -> String {
    // r[impl cairn.change_dependency_graph.render_formats]
    let mut lines = vec!["digraph change_dependencies {".to_string()];
    for name in graph_render_names(graph) {
        lines.push(format!("  \"{}\";", escape_graph_label(&name)));
    }
    for external in &graph.external_nodes {
        let escaped = escape_graph_label(&external.id);
        lines.push(format!(
            "  \"{escaped}\" [shape=box, style=dashed, label=\"external: {escaped}\"];"
        ));
    }
    for edge in sorted_graph_edges(graph) {
        let label = if edge.satisfied {
            "satisfied archived"
        } else {
            "active blocker"
        };
        lines.push(format!(
            "  \"{}\" -> \"{}\" [label=\"{label}\"];",
            escape_graph_label(&edge.dependency),
            escape_graph_label(&edge.dependent)
        ));
    }
    for edge in sorted_external_graph_edges(graph) {
        lines.push(format!(
            "  \"{}\" -> \"{}\" [style=dashed, label=\"external dependency\"];",
            escape_graph_label(&edge.external_dependency),
            escape_graph_label(&edge.dependent)
        ));
    }
    lines.push("}".to_string());
    render_lines(lines)
}

fn dependency_edit_plan(
    action: ChangeDependencyEditAction,
    change: &str,
    dependency: &str,
    before: Vec<String>,
    after: Vec<String>,
    issues: Vec<ChangeDependencyIssue>,
) -> ChangeDependencyEditPlan {
    ChangeDependencyEditPlan {
        action,
        change: change.to_string(),
        dependency: dependency.to_string(),
        valid: issues.is_empty(),
        changed: before != after,
        before,
        after,
        issues,
    }
}

fn known_change_names_for_status(
    changes: &[crate::verified::repo::ChangeStatus],
    archived_changes: &[String],
) -> std::collections::BTreeSet<String> {
    let active_set = sorted_active_names(changes)
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();
    let archived_set = sorted_archived_names(archived_changes)
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();
    known_change_names(&active_set, &archived_set)
}

fn apply_dependency_edit(
    before: &[String],
    dependency: &str,
    action: ChangeDependencyEditAction,
) -> Vec<String> {
    let mut dependencies = before.to_vec();
    match action {
        ChangeDependencyEditAction::Add => dependencies.push(dependency.to_string()),
        ChangeDependencyEditAction::Remove => {
            dependencies.retain(|existing| existing != dependency);
        }
    }
    dependencies.sort();
    dependencies.dedup();
    dependencies
}

fn changes_with_dependency_update(
    changes: &[crate::verified::repo::ChangeStatus],
    change_name: &str,
    dependencies: &[String],
) -> Vec<crate::verified::repo::ChangeStatus> {
    changes
        .iter()
        .map(|change| {
            let mut updated = change.clone();
            if updated.name == change_name {
                updated.metadata.depends_on = dependencies.to_vec();
            }
            updated
        })
        .collect()
}

fn graph_render_names(graph: &ChangeDependencyGraph) -> Vec<String> {
    let mut names = std::collections::BTreeSet::new();
    for node in &graph.nodes {
        names.insert(node.name.clone());
    }
    for edge in &graph.edges {
        names.insert(edge.dependent.clone());
        names.insert(edge.dependency.clone());
    }
    names.into_iter().collect()
}

fn graph_node_ids(names: &[String]) -> std::collections::BTreeMap<String, String> {
    names
        .iter()
        .enumerate()
        .map(|(index, name)| (name.clone(), format!("n{index}")))
        .collect()
}

fn external_graph_node_ids(
    external_nodes: &[ExternalDependencyNode],
) -> std::collections::BTreeMap<String, String> {
    external_nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.clone(), format!("ext{index}")))
        .collect()
}

fn sorted_graph_edges(graph: &ChangeDependencyGraph) -> Vec<ChangeDependencyEdge> {
    let mut edges = graph.edges.clone();
    edges.sort_by(|left, right| {
        left.dependency
            .cmp(&right.dependency)
            .then(left.dependent.cmp(&right.dependent))
            .then(left.satisfied.cmp(&right.satisfied))
    });
    edges
}

fn sorted_external_graph_edges(graph: &ChangeDependencyGraph) -> Vec<ExternalDependencyEdge> {
    let mut edges = graph.external_edges.clone();
    edges.sort_by(|left, right| {
        left.external_dependency
            .cmp(&right.external_dependency)
            .then(left.dependent.cmp(&right.dependent))
    });
    edges
}

fn escape_graph_label(value: &str) -> String {
    value.replace('"', "\\\"")
}

fn render_lines(lines: Vec<String>) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

pub fn build_change_dependency_graph(
    changes: &[crate::verified::repo::ChangeStatus],
    archived_changes: &[String],
) -> ChangeDependencyGraph {
    let empty_external = std::collections::BTreeSet::new();
    build_change_dependency_graph_with_external_evidence(changes, archived_changes, &empty_external)
}

/// Build and validate the change dependency graph, treating any
/// `external_depends_on` entry not present in `satisfied_external_dependencies`
/// as an explicit readiness blocker (fail-closed by default).
pub fn build_change_dependency_graph_with_external_evidence(
    changes: &[crate::verified::repo::ChangeStatus],
    archived_changes: &[String],
    satisfied_external_dependencies: &std::collections::BTreeSet<String>,
) -> ChangeDependencyGraph {
    // r[impl cairn.change_dependency_graph.graph_validation]
    // r[impl cairn.change_dependency_graph.trellis_primitives]
    // r[impl cairn.change_dependency_graph.trellis_primitives.portable]
    let active_names = sorted_active_names(changes);
    let active_set = active_names
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    let archived_set = sorted_archived_names(archived_changes)
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();
    let known_set = known_change_names(&active_set, &archived_set);
    let mut context = GraphBuildContext {
        known_set,
        active_set,
        archived_set,
        satisfied_external: satisfied_external_dependencies,
        nodes: initial_nodes(&active_names),
        edges: Vec::new(),
        external_nodes: std::collections::BTreeMap::new(),
        external_edges: Vec::new(),
        topological_edges: Vec::new(),
        issues: Vec::new(),
    };

    for overlapping in context.active_set.intersection(&context.archived_set) {
        context.issues.push(ChangeDependencyIssue {
            change: overlapping.clone(),
            code: DEPENDENCY_ISSUE_ACTIVE_ARCHIVE_CONFLICT.to_string(),
            dependency: None,
            message: format!("change {overlapping} is present in both active and archived sets"),
        });
    }

    for change in sorted_changes(changes) {
        for metadata_issue in &change.metadata_issues {
            context.issues.push(ChangeDependencyIssue {
                change: change.name.clone(),
                code: DEPENDENCY_ISSUE_METADATA_INVALID.to_string(),
                dependency: None,
                message: metadata_issue.clone(),
            });
        }
        let declared_dependencies = sorted_dependencies(&change.metadata.depends_on);
        let unique_dependencies =
            unique_dependencies(&declared_dependencies, &change.name, &mut context.issues);
        for dependency in unique_dependencies {
            record_dependency_edge(&change.name, &dependency, &mut context);
        }
        let declared_external = sorted_dependencies(&change.metadata.external_depends_on);
        let unique_external =
            unique_external_dependencies(&declared_external, &change.name, &mut context.issues);
        for external in unique_external {
            record_external_dependency_edge(&change.name, &external, &mut context);
        }
    }

    sort_node_fields(&mut context.nodes);
    context.edges.sort_by(|left, right| {
        left.dependent
            .cmp(&right.dependent)
            .then(left.dependency.cmp(&right.dependency))
    });
    for external in context.external_nodes.values_mut() {
        external.blocks.sort();
        external.blocks.dedup();
    }
    context.external_edges.sort_by(|left, right| {
        left.dependent
            .cmp(&right.dependent)
            .then(left.external_dependency.cmp(&right.external_dependency))
    });

    let topological =
        crate::verified::dag::topological_order(&active_names, &context.topological_edges);
    for cyclic_node in &topological.blocked_nodes {
        context.issues.push(ChangeDependencyIssue {
            change: cyclic_node.clone(),
            code: DEPENDENCY_ISSUE_CYCLE.to_string(),
            dependency: None,
            message: format!("change {cyclic_node} is in a dependency cycle"),
        });
    }
    context.issues.sort_by(|left, right| {
        left.change
            .cmp(&right.change)
            .then(left.code.cmp(&right.code))
            .then(left.dependency.cmp(&right.dependency))
            .then(left.message.cmp(&right.message))
    });

    mark_dependency_readiness(&mut context.nodes, &context.issues);
    let nodes = context.nodes.into_values().collect::<Vec<_>>();
    let external_nodes = context.external_nodes.into_values().collect::<Vec<_>>();

    ChangeDependencyGraph {
        valid: context.issues.is_empty(),
        nodes,
        edges: context.edges,
        external_nodes,
        external_edges: context.external_edges,
        issues: context.issues,
        drain_order: topological.order,
    }
}

pub fn change_dependency_issue_messages(graph: &ChangeDependencyGraph) -> Vec<String> {
    graph
        .issues
        .iter()
        .map(change_dependency_issue_message)
        .collect()
}

pub fn dependency_blockers_for_change(
    graph: &ChangeDependencyGraph,
    change_name: &str,
) -> Vec<String> {
    let mut blockers = Vec::new();
    if let Some(node) = graph.nodes.iter().find(|node| node.name == change_name) {
        for dependency in &node.blocked_by {
            blockers.push(format!(
                "{change_name}: {DEPENDENCY_BLOCKER_UNSATISFIED}: dependency {dependency} is not archived"
            ));
        }
        for external in &node.external_dependencies {
            if !node.satisfied_dependencies.contains(external) {
                blockers.push(format!(
                    "{change_name}: {EXTERNAL_DEPENDENCY_BLOCKER_UNSATISFIED}: external dependency {external} is not satisfied"
                ));
            }
        }
    }
    blockers.extend(
        graph
            .issues
            .iter()
            .filter(|issue| issue.change == change_name)
            .map(change_dependency_issue_message),
    );
    blockers.sort();
    blockers.dedup();
    blockers
}

fn change_dependency_issue_message(issue: &ChangeDependencyIssue) -> String {
    format!("{}: {}: {}", issue.change, issue.code, issue.message)
}

fn sorted_active_names(changes: &[crate::verified::repo::ChangeStatus]) -> Vec<String> {
    let mut names = changes
        .iter()
        .map(|change| change.name.clone())
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    names
}

fn sorted_archived_names(archived_changes: &[String]) -> Vec<String> {
    let mut names = archived_changes.to_vec();
    names.sort();
    names.dedup();
    names
}

fn known_change_names(
    active_set: &std::collections::BTreeSet<String>,
    archived_set: &std::collections::BTreeSet<String>,
) -> std::collections::BTreeSet<String> {
    let mut known = active_set.clone();
    known.extend(archived_set.iter().cloned());
    known
}

fn initial_nodes(
    active_names: &[String],
) -> std::collections::BTreeMap<String, ChangeDependencyNode> {
    active_names
        .iter()
        .map(|name| {
            (
                name.clone(),
                ChangeDependencyNode {
                    name: name.clone(),
                    dependencies: Vec::new(),
                    external_dependencies: Vec::new(),
                    satisfied_dependencies: Vec::new(),
                    blocked_by: Vec::new(),
                    blocks: Vec::new(),
                    dependency_ready: true,
                },
            )
        })
        .collect()
}

fn sorted_changes(
    changes: &[crate::verified::repo::ChangeStatus],
) -> Vec<&crate::verified::repo::ChangeStatus> {
    let mut sorted = changes.iter().collect::<Vec<_>>();
    sorted.sort_by(|left, right| left.name.cmp(&right.name));
    sorted
}

fn sorted_dependencies(dependencies: &[String]) -> Vec<String> {
    let mut sorted = dependencies.to_vec();
    sorted.sort();
    sorted
}

fn unique_dependencies(
    sorted_dependencies: &[String],
    change_name: &str,
    issues: &mut Vec<ChangeDependencyIssue>,
) -> Vec<String> {
    let mut unique = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut duplicates = std::collections::BTreeSet::new();
    for dependency in sorted_dependencies {
        if !seen.insert(dependency.clone()) {
            duplicates.insert(dependency.clone());
            continue;
        }
        unique.push(dependency.clone());
    }
    for dependency in duplicates {
        issues.push(ChangeDependencyIssue {
            change: change_name.to_string(),
            code: DEPENDENCY_ISSUE_DUPLICATE.to_string(),
            dependency: Some(dependency.clone()),
            message: format!("dependency {dependency} is declared more than once"),
        });
    }
    unique
}

fn record_dependency_edge(
    change_name: &str,
    dependency: &str,
    context: &mut GraphBuildContext<'_>,
) {
    if dependency == change_name {
        context.issues.push(ChangeDependencyIssue {
            change: change_name.to_string(),
            code: DEPENDENCY_ISSUE_SELF.to_string(),
            dependency: Some(dependency.to_string()),
            message: format!("change {change_name} depends on itself"),
        });
        return;
    }
    if !context.known_set.contains(dependency) {
        context.issues.push(ChangeDependencyIssue {
            change: change_name.to_string(),
            code: DEPENDENCY_ISSUE_UNKNOWN.to_string(),
            dependency: Some(dependency.to_string()),
            message: format!("dependency {dependency} is not active or archived"),
        });
        return;
    }

    let is_archived = context.archived_set.contains(dependency);
    context.edges.push(ChangeDependencyEdge {
        dependent: change_name.to_string(),
        dependency: dependency.to_string(),
        satisfied: is_archived,
    });
    if let Some(node) = context.nodes.get_mut(change_name) {
        node.dependencies.push(dependency.to_string());
        if is_archived {
            node.satisfied_dependencies.push(dependency.to_string());
        }
    }
    if context.active_set.contains(dependency) {
        if let Some(node) = context.nodes.get_mut(change_name) {
            node.blocked_by.push(dependency.to_string());
        }
        if let Some(dependency_node) = context.nodes.get_mut(dependency) {
            dependency_node.blocks.push(change_name.to_string());
        }
        context
            .topological_edges
            .push((dependency.to_string(), change_name.to_string()));
    }
}

fn unique_external_dependencies(
    sorted_dependencies: &[String],
    change_name: &str,
    issues: &mut Vec<ChangeDependencyIssue>,
) -> Vec<String> {
    let mut unique = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut duplicates = std::collections::BTreeSet::new();
    for dependency in sorted_dependencies {
        if !seen.insert(dependency.clone()) {
            duplicates.insert(dependency.clone());
            continue;
        }
        unique.push(dependency.clone());
    }
    for dependency in duplicates {
        issues.push(ChangeDependencyIssue {
            change: change_name.to_string(),
            code: EXTERNAL_DEPENDENCY_ISSUE_DUPLICATE.to_string(),
            dependency: Some(dependency.clone()),
            message: format!("external dependency {dependency} is declared more than once"),
        });
    }
    unique
}

fn record_external_dependency_edge(
    change_name: &str,
    external_dependency: &str,
    context: &mut GraphBuildContext<'_>,
) {
    let parsed = match validate_external_dependency_ref(external_dependency) {
        Ok(parsed) => parsed,
        Err(error) => {
            context.issues.push(ChangeDependencyIssue {
                change: change_name.to_string(),
                code: EXTERNAL_DEPENDENCY_ISSUE_INVALID_ID.to_string(),
                dependency: Some(external_dependency.to_string()),
                message: format!("invalid external dependency id {external_dependency}: {error}"),
            });
            return;
        }
    };
    if let Some(node) = context.nodes.get_mut(change_name) {
        node.external_dependencies
            .push(external_dependency.to_string());
        if context.satisfied_external.contains(external_dependency) {
            node.satisfied_dependencies
                .push(external_dependency.to_string());
        }
    }
    context
        .external_nodes
        .entry(external_dependency.to_string())
        .or_insert_with(|| ExternalDependencyNode {
            id: external_dependency.to_string(),
            owner: parsed.owner,
            repo: parsed.repo,
            change: parsed.change,
            blocks: Vec::new(),
        })
        .blocks
        .push(change_name.to_string());
    context.external_edges.push(ExternalDependencyEdge {
        dependent: change_name.to_string(),
        external_dependency: external_dependency.to_string(),
    });
}

fn sort_node_fields(nodes: &mut std::collections::BTreeMap<String, ChangeDependencyNode>) {
    for node in nodes.values_mut() {
        node.dependencies.sort();
        node.dependencies.dedup();
        node.external_dependencies.sort();
        node.external_dependencies.dedup();
        node.satisfied_dependencies.sort();
        node.satisfied_dependencies.dedup();
        node.blocked_by.sort();
        node.blocked_by.dedup();
        node.blocks.sort();
        node.blocks.dedup();
    }
}

fn mark_dependency_readiness(
    nodes: &mut std::collections::BTreeMap<String, ChangeDependencyNode>,
    issues: &[ChangeDependencyIssue],
) {
    let issue_changes = issues
        .iter()
        .map(|issue| issue.change.clone())
        .collect::<std::collections::BTreeSet<_>>();
    for node in nodes.values_mut() {
        let has_unsatisfied_external = node
            .external_dependencies
            .iter()
            .any(|external| !node.satisfied_dependencies.contains(external));
        node.dependency_ready = node.blocked_by.is_empty()
            && !has_unsatisfied_external
            && !issue_changes.contains(&node.name);
    }
}

impl ChangeDependencyGraph {
    pub fn node(&self, name: &str) -> Option<&ChangeDependencyNode> {
        self.nodes.iter().find(|node| node.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(name: &str, depends_on: &[&str]) -> crate::verified::repo::ChangeStatus {
        crate::verified::repo::ChangeStatus {
            name: name.to_string(),
            path: format!(".cairn/changes/{name}"),
            has_proposal: true,
            has_design: true,
            has_tasks: true,
            delta_specs: vec![format!(".cairn/changes/{name}/specs/demo/spec.md")],
            executable_contracts: Vec::new(),
            task_counts: Some(crate::verified::repo::TaskCounts {
                total: TASK_TOTAL,
                done: TASK_TOTAL,
                in_progress: 0,
                todo: 0,
                unmarked: 0,
            }),
            metadata: crate::verified::repo::ChangeMetadata {
                groups: Vec::new(),
                target_date: None,
                status: None,
                depends_on: depends_on
                    .iter()
                    .map(|dependency| (*dependency).to_string())
                    .collect(),
                external_depends_on: Vec::new(),
                cross_repo_dependencies: Vec::new(),
            },
            metadata_issues: Vec::new(),
        }
    }

    const TASK_TOTAL: usize = 2;

    #[test]
    fn empty_graph_is_ready() {
        // r[verify cairn.change_dependency_graph.positive_negative_tests]
        // r[verify cairn.change_dependency_graph.positive_negative_tests.positive]
        let graph = build_change_dependency_graph(&[change("alpha", &[])], &[]);
        assert!(graph.valid);
        assert_eq!(graph.drain_order, vec!["alpha".to_string()]);
        assert!(graph
            .node("alpha")
            .is_some_and(|node| node.dependency_ready));
        assert!(graph.issues.is_empty());
    }

    #[test]
    fn archived_dependencies_are_satisfied() {
        // r[verify cairn.change_dependency_graph.positive_negative_tests]
        // r[verify cairn.change_dependency_graph.positive_negative_tests.positive]
        // r[verify cairn.change_dependency_graph.drain_order.archived]
        let graph =
            build_change_dependency_graph(&[change("beta", &["alpha"])], &["alpha".to_string()]);
        assert!(graph.valid);
        let node = graph.node("beta");
        assert!(node.is_some_and(|node| node.blocked_by.is_empty()));
        assert!(graph.edges[0].satisfied);
        assert_eq!(graph.drain_order, vec!["beta".to_string()]);
    }

    #[test]
    fn active_dependencies_order_before_dependents() {
        // r[verify cairn.change_dependency_graph.positive_negative_tests]
        // r[verify cairn.change_dependency_graph.positive_negative_tests.positive]
        // r[verify cairn.change_dependency_graph.graph_validation.acyclic]
        let graph =
            build_change_dependency_graph(&[change("beta", &["alpha"]), change("alpha", &[])], &[]);
        assert!(graph.valid);
        assert_eq!(
            graph.drain_order,
            vec!["alpha".to_string(), "beta".to_string()]
        );
        let beta = graph.node("beta");
        assert!(beta.is_some_and(|node| node.blocked_by == vec!["alpha".to_string()]));
        let alpha = graph.node("alpha");
        assert!(alpha.is_some_and(|node| node.blocks == vec!["beta".to_string()]));
    }

    #[test]
    fn invalid_edges_report_issue_codes() {
        // r[verify cairn.change_dependency_graph.positive_negative_tests]
        // r[verify cairn.change_dependency_graph.positive_negative_tests.negative]
        let graph = build_change_dependency_graph(
            &[
                change("alpha", &["missing", "missing"]),
                change("beta", &["beta"]),
            ],
            &[],
        );
        assert!(!graph.valid);
        let codes = graph
            .issues
            .iter()
            .map(|issue| issue.code.as_str())
            .collect::<Vec<_>>();
        assert!(codes.contains(&DEPENDENCY_ISSUE_DUPLICATE));
        assert!(codes.contains(&DEPENDENCY_ISSUE_UNKNOWN));
        assert!(codes.contains(&DEPENDENCY_ISSUE_SELF));
    }

    #[test]
    fn cycles_are_rejected_without_ready_nodes() {
        // r[verify cairn.change_dependency_graph.positive_negative_tests]
        // r[verify cairn.change_dependency_graph.positive_negative_tests.negative]
        // r[verify cairn.change_dependency_graph.graph_validation.cycle]
        let graph = build_change_dependency_graph(
            &[change("alpha", &["beta"]), change("beta", &["alpha"])],
            &[],
        );
        assert!(!graph.valid);
        assert!(graph.drain_order.is_empty());
        let codes = graph
            .issues
            .iter()
            .map(|issue| issue.code.as_str())
            .collect::<Vec<_>>();
        assert!(codes.iter().all(|code| *code == DEPENDENCY_ISSUE_CYCLE));
        assert!(graph
            .node("alpha")
            .is_some_and(|node| !node.dependency_ready));
    }

    #[test]
    fn dependency_edit_add_and_remove_are_sorted_and_metadata_safe() {
        // r[verify cairn.change_dependency_graph.authoring_cli.tests.positive]
        // r[verify cairn.change_dependency_graph.authoring_cli]
        // r[verify cairn.change_dependency_graph.authoring_cli.execute]
        // r[verify cairn.change_dependency_graph.authoring_cli.remove]
        let changes = [
            change("gamma", &[]),
            change("alpha", &[]),
            change("beta", &[]),
        ];
        let add = plan_change_dependency_edit(
            &changes,
            &[],
            "gamma",
            "alpha",
            ChangeDependencyEditAction::Add,
        );

        assert!(add.valid, "{:?}", add.issues);
        assert!(add.changed);
        assert_eq!(add.after, vec!["alpha".to_string()]);

        let metadata = change_metadata_with_dependencies(&changes[0], add.after);
        let rendered = render_change_metadata_json(&metadata).expect("metadata renders");
        assert!(rendered.contains("depends_on"));
        assert!(!rendered.contains("[]"));

        let changes = [change("gamma", &["alpha"]), change("alpha", &[])];
        let remove = plan_change_dependency_edit(
            &changes,
            &[],
            "gamma",
            "alpha",
            ChangeDependencyEditAction::Remove,
        );
        assert!(remove.valid, "{:?}", remove.issues);
        assert!(remove.changed);
        assert!(remove.after.is_empty());
        let metadata = change_metadata_with_dependencies(&changes[0], remove.after);
        let rendered = render_change_metadata_json(&metadata).expect("metadata renders");
        assert!(!rendered.contains("depends_on"));
    }

    #[test]
    fn dependency_edit_rejects_duplicate_unknown_self_and_cycles() {
        // r[verify cairn.change_dependency_graph.authoring_cli.tests.negative]
        // r[verify cairn.change_dependency_graph.authoring_cli.invalid]
        let changes = [change("alpha", &["beta"]), change("beta", &[])];
        let duplicate = plan_change_dependency_edit(
            &changes,
            &[],
            "alpha",
            "beta",
            ChangeDependencyEditAction::Add,
        );
        assert!(!duplicate.valid);
        assert!(duplicate
            .issues
            .iter()
            .any(|issue| issue.code == DEPENDENCY_ISSUE_DUPLICATE));

        let unknown = plan_change_dependency_edit(
            &changes,
            &[],
            "alpha",
            "missing",
            ChangeDependencyEditAction::Add,
        );
        assert!(!unknown.valid);
        assert!(unknown
            .issues
            .iter()
            .any(|issue| issue.code == DEPENDENCY_ISSUE_UNKNOWN));

        let self_dependency = plan_change_dependency_edit(
            &changes,
            &[],
            "alpha",
            "alpha",
            ChangeDependencyEditAction::Add,
        );
        assert!(!self_dependency.valid);
        assert!(self_dependency
            .issues
            .iter()
            .any(|issue| issue.code == DEPENDENCY_ISSUE_SELF));

        let cycle = plan_change_dependency_edit(
            &changes,
            &[],
            "beta",
            "alpha",
            ChangeDependencyEditAction::Add,
        );
        assert!(!cycle.valid);
        assert!(cycle
            .issues
            .iter()
            .any(|issue| issue.code == DEPENDENCY_ISSUE_CYCLE));
    }

    #[test]
    fn graph_rendering_and_next_ready_are_deterministic() {
        // r[verify cairn.change_dependency_graph.authoring_cli.tests.positive]
        // r[verify cairn.change_dependency_graph.render_formats]
        // r[verify cairn.change_dependency_graph.render_formats.human]
        // r[verify cairn.change_dependency_graph.next_ready]
        // r[verify cairn.change_dependency_graph.next_ready.ready]
        let graph =
            build_change_dependency_graph(&[change("beta", &["alpha"]), change("alpha", &[])], &[]);
        let mermaid = render_change_dependency_graph_mermaid(&graph);
        let dot = render_change_dependency_graph_dot(&graph);
        assert!(mermaid.contains("flowchart TD"));
        assert!(mermaid.contains("active blocker"));
        assert!(dot.contains("digraph change_dependencies"));
        assert!(dot.contains("active blocker"));

        let next = next_ready_change(&graph);
        assert_eq!(next.ready, Some("alpha".to_string()));
        assert_eq!(next.blocked[0].change, "beta");
        assert!(next.blocked[0].blockers[0].contains("alpha"));

        // r[verify cairn.change_dependency_graph.next_ready.blocked]
        let cycle = build_change_dependency_graph(
            &[change("alpha", &["beta"]), change("beta", &["alpha"])],
            &[],
        );
        let blocked = next_ready_change(&cycle);
        assert_eq!(blocked.ready, None);
        assert_eq!(blocked.blocked.len(), 2);
    }

    #[test]
    fn external_depends_on_validates_fail_closed_and_renders_in_all_formats() {
        let parsed = validate_external_dependency_ref("OnixResearch/vein:fleet-leaf-index")
            .expect("valid external ref");
        assert_eq!(parsed.owner, "OnixResearch");
        assert_eq!(parsed.repo, "vein");
        assert_eq!(parsed.change, "fleet-leaf-index");

        for invalid in [
            "",
            "vein:fleet-leaf-index",
            "OnixResearch/vein",
            "OnixResearch/vein:",
            "OnixResearch/vein:Bad_Slug",
            "OnixResearch/vein/extra:slug",
            "OnixResearch/vein:a:b",
            "-bad/vein:slug",
            "OnixResearch/..bad:slug",
        ] {
            assert!(
                validate_external_dependency_ref(invalid).is_err(),
                "expected invalid external ref: {invalid}"
            );
        }

        let mut beta = change("beta", &["alpha"]);
        beta.metadata.external_depends_on = vec!["OnixResearch/vein:fleet-leaf-index".to_string()];
        let graph = build_change_dependency_graph(&[beta, change("alpha", &[])], &[]);
        assert!(graph.valid, "{:?}", graph.issues);
        assert_eq!(graph.external_nodes.len(), 1);
        assert_eq!(
            graph.external_nodes[0].id,
            "OnixResearch/vein:fleet-leaf-index"
        );
        assert_eq!(graph.external_nodes[0].owner, "OnixResearch");
        assert_eq!(graph.external_nodes[0].repo, "vein");
        assert_eq!(graph.external_nodes[0].change, "fleet-leaf-index");
        assert_eq!(graph.external_nodes[0].blocks, vec!["beta".to_string()]);
        assert_eq!(graph.external_edges.len(), 1);
        assert_eq!(graph.external_edges[0].dependent, "beta");
        assert_eq!(
            graph.external_edges[0].external_dependency,
            "OnixResearch/vein:fleet-leaf-index"
        );

        let mermaid = render_change_dependency_graph_mermaid(&graph);
        assert!(mermaid.contains("ext0([\"external: OnixResearch/vein:fleet-leaf-index\"])"));
        assert!(mermaid.contains("ext0 -.->|\"external dependency\"|"));

        let dot = render_change_dependency_graph_dot(&graph);
        assert!(dot.contains(
            "\"OnixResearch/vein:fleet-leaf-index\" [shape=box, style=dashed, label=\"external: OnixResearch/vein:fleet-leaf-index\"];"
        ));
        assert!(dot.contains(
            "\"OnixResearch/vein:fleet-leaf-index\" -> \"beta\" [style=dashed, label=\"external dependency\"];"
        ));

        let mut dup = change("gamma", &[]);
        dup.metadata.external_depends_on = vec![
            "OnixResearch/vein:fleet-leaf-index".to_string(),
            "OnixResearch/vein:fleet-leaf-index".to_string(),
        ];
        let dup_graph = build_change_dependency_graph(&[dup], &[]);
        assert!(!dup_graph.valid);
        assert!(dup_graph
            .issues
            .iter()
            .any(|issue| issue.code == EXTERNAL_DEPENDENCY_ISSUE_DUPLICATE));
    }

    #[test]
    fn unresolved_external_depends_on_blocks_readiness_until_evidenced() {
        let mut consumer = change("consumer", &[]);
        consumer.metadata.external_depends_on =
            vec!["OnixResearch/vein:fleet-leaf-index".to_string()];

        // Default graph fails closed: unresolved external dependency blocks readiness.
        let blocked_graph = build_change_dependency_graph(std::slice::from_ref(&consumer), &[]);
        assert!(blocked_graph.valid);
        assert!(blocked_graph
            .node("consumer")
            .is_some_and(|node| !node.dependency_ready));
        let blockers = dependency_blockers_for_change(&blocked_graph, "consumer");
        assert!(blockers
            .iter()
            .any(|b| b.contains(EXTERNAL_DEPENDENCY_BLOCKER_UNSATISFIED)
                && b.contains("OnixResearch/vein:fleet-leaf-index")));
        let next = next_ready_change(&blocked_graph);
        assert_eq!(next.ready, None);
        assert_eq!(next.blocked.len(), 1);

        // Passing verified external evidence satisfies the dependency and unblocks readiness.
        let mut satisfied = std::collections::BTreeSet::new();
        satisfied.insert("OnixResearch/vein:fleet-leaf-index".to_string());
        let ready_graph =
            build_change_dependency_graph_with_external_evidence(&[consumer], &[], &satisfied);
        assert!(ready_graph.valid);
        assert!(ready_graph
            .node("consumer")
            .is_some_and(|node| node.dependency_ready));
        assert!(dependency_blockers_for_change(&ready_graph, "consumer").is_empty());
        assert_eq!(
            next_ready_change(&ready_graph).ready,
            Some("consumer".to_string())
        );
    }

    #[test]
    fn metadata_issues_and_active_archive_overlap_fail_closed() {
        let mut malformed = change("broken", &[]);
        malformed
            .metadata_issues
            .push("broken: metadata.json is not valid JSON".to_string());
        let graph = build_change_dependency_graph(&[malformed], &[]);
        assert!(!graph.valid);
        assert!(graph
            .node("broken")
            .is_some_and(|node| !node.dependency_ready));
        assert!(graph
            .issues
            .iter()
            .any(|issue| issue.code == DEPENDENCY_ISSUE_METADATA_INVALID));
        assert!(!dependency_blockers_for_change(&graph, "broken").is_empty());

        let overlap =
            build_change_dependency_graph(&[change("alpha", &[])], &["alpha".to_string()]);
        assert!(!overlap.valid);
        assert!(overlap
            .node("alpha")
            .is_some_and(|node| !node.dependency_ready));
        assert!(overlap
            .issues
            .iter()
            .any(|issue| issue.code == DEPENDENCY_ISSUE_ACTIVE_ARCHIVE_CONFLICT));
    }
}
