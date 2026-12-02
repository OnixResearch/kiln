//! Bounded COB operation-history traversal for object detail reads.

const MAX_ACTION_BYTES: usize = 262_144;
const MAX_HISTORY_BYTES: usize = 1_048_576;
const MAX_OPERATIONS: usize = 128;
const MAX_PARENTS: usize = 128;
const MAX_TRAVERSAL_STEPS: usize = MAX_OPERATIONS * MAX_PARENTS + super::MAX_REF_TIPS;

fn actions(
    repository: &git2::Repository,
    tree: &git2::Tree<'_>,
    retained: &mut usize,
) -> Result<Vec<serde_json::Value>, ()> {
    let mut actions = std::collections::BTreeMap::new();
    for entry in tree.iter() {
        let name = entry.name().map_err(|_| ())?;
        if !name.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let index = name.parse::<usize>().map_err(|_| ())?;
        if index >= super::store::MAX_ACTIONS
            || (name.len() > 1 && name.starts_with('0'))
            || actions.len() >= super::store::MAX_ACTIONS
        {
            return Err(());
        }
        let bytes = super::git::blob(repository, &entry, MAX_ACTION_BYTES)?;
        *retained = retained.checked_add(bytes.size()).ok_or(())?;
        if *retained > MAX_HISTORY_BYTES {
            return Err(());
        }
        if actions.len() >= super::store::MAX_ACTIONS {
            return Err(());
        }
        let value: serde_json::Value = serde_json::from_slice(bytes.content()).map_err(|_| ())?;
        actions.insert(
            index,
            serde_json::json!({
                "index": index,
                "blob_id": entry.id().to_string(),
                "bytes": bytes.size(),
                "value": value,
            }),
        );
    }
    if actions.is_empty() || actions.keys().copied().ne(0..actions.len()) {
        return Err(());
    }
    Ok(actions.into_values().collect())
}

fn history_parents(commit: &git2::Commit<'_>) -> Result<Vec<git2::Oid>, ()> {
    if commit.parent_count() > MAX_PARENTS {
        return Err(());
    }
    let message = commit.message().map_err(|_| ())?;
    let trailers = git2::message_trailers_strs(message).map_err(|_| ())?;
    let mut related = std::collections::BTreeSet::new();
    for (key, value) in trailers.iter() {
        if key == "Rad-Resource" || key == "Rad-Related" {
            if related.len() >= MAX_PARENTS {
                return Err(());
            }
            related.insert(git2::Oid::from_str(value).map_err(|_| ())?);
        }
    }
    Ok(commit
        .parent_ids()
        .filter(|parent| !related.contains(parent))
        .collect())
}

fn read_operation(
    repository: &git2::Repository,
    oid: git2::Oid,
    type_name: &str,
    retained: &mut usize,
) -> Result<(Vec<git2::Oid>, serde_json::Value), ()> {
    let commit = super::git::commit(repository, oid)?;
    let tree = super::git::tree(repository, &commit)?;
    super::git::manifest(repository, &tree, type_name)?;
    let contents = actions(repository, &tree, retained)?;
    let parents = history_parents(&commit)?;
    let author = commit.author();
    let payload = serde_json::json!({
        "id": oid.to_string(),
        "git_parents": commit.parent_ids().map(|id| id.to_string()).collect::<Vec<_>>(),
        "history_parents": parents.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "message": commit.message().map_err(|_| ())?,
        "author_name": author.name().map_err(|_| ())?,
        "author_email": author.email().map_err(|_| ())?,
        "recorded_at_ms": commit.time().seconds().checked_mul(1000),
        "signature_status": "not_verified",
        "actions": contents,
    });
    Ok((parents, payload))
}

// r[impl kiln.dashboard.cobs.read] r[impl kiln.dashboard.cobs.authority]
pub(super) fn detail(
    policy: &super::RepositoryPolicy,
    type_name: &str,
    object_id: &str,
) -> Result<Option<serde_json::Value>, ()> {
    let repository = super::git::open(policy)?;
    let before = super::git::scan(&repository)?;
    let key = (type_name.to_owned(), object_id.to_owned());
    let Some(tips) = before.get(&key) else {
        return Ok(None);
    };
    let object = super::store::row(
        &repository,
        policy,
        key.0.clone(),
        key.1.clone(),
        tips.clone(),
    )?;
    let root = git2::Oid::from_str(object_id).map_err(|_| ())?;
    let mut pending = tips
        .iter()
        .map(|tip| git2::Oid::from_str(&tip.operation_id).map_err(|_| ()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut visited = std::collections::BTreeSet::new();
    let mut operations = std::collections::BTreeMap::new();
    let mut retained = 0;
    for _ in 0..MAX_TRAVERSAL_STEPS {
        let Some(oid) = pending.pop() else {
            break;
        };
        if visited.contains(&oid) {
            continue;
        }
        if visited.len() >= MAX_OPERATIONS {
            return Err(());
        }
        visited.insert(oid);
        let (parents, payload) = read_operation(&repository, oid, type_name, &mut retained)?;
        if oid != root {
            if parents.is_empty() || pending.len().saturating_add(parents.len()) > MAX_OPERATIONS {
                return Err(());
            }
            pending.extend(parents.iter().copied());
        }
        if operations.len() >= MAX_OPERATIONS {
            return Err(());
        }
        operations.insert(oid, payload);
    }
    if !pending.is_empty()
        || !visited.contains(&root)
        || super::git::scan(&repository)?.get(&key) != Some(tips)
    {
        return Err(());
    }
    Ok(Some(serde_json::json!({
        "identity": object,
        "operations": operations.into_values().collect::<Vec<_>>(),
        "operation_count": visited.len(),
        "retained_action_bytes": retained,
        "observation": "raw_local_history",
        "signatures_verified": false,
        "reduced_state": null,
    })))
}
