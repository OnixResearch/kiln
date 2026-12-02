const MAX_OPERATIONS: usize = 16;

pub struct OperationSpec<'a> {
    pub id: git2::Oid,
    pub message: &'a str,
    pub git_parents: &'a [git2::Oid],
    pub history_parents: &'a [git2::Oid],
    pub actions: &'a [serde_json::Value],
}

pub fn expected_operation(
    repository: &git2::Repository,
    spec: &OperationSpec<'_>,
) -> crate::helpers::TestResult<serde_json::Value> {
    let tree = repository.find_commit(spec.id)?.tree()?;
    let mut rendered_actions = Vec::with_capacity(spec.actions.len());
    for (index, action) in spec.actions.iter().enumerate() {
        if rendered_actions.len() >= MAX_OPERATIONS {
            return Err("expected action limit exceeded".into());
        }
        let entry = tree
            .get_name(&index.to_string())
            .ok_or("fixture action tree entry absent")?;
        let bytes = serde_json::to_vec(action)?.len();
        rendered_actions.push(serde_json::json!({
            "index": index,
            "blob_id": entry.id().to_string(),
            "bytes": bytes,
            "value": action,
        }));
    }
    let git_parents: Vec<String> = spec.git_parents.iter().map(ToString::to_string).collect();
    let history_parents: Vec<String> = spec
        .history_parents
        .iter()
        .map(ToString::to_string)
        .collect();
    Ok(serde_json::json!({
        "id": spec.id.to_string(),
        "git_parents": git_parents,
        "history_parents": history_parents,
        "message": spec.message,
        "author_name": "COB fixture",
        "author_email": "cob@example.invalid",
        "recorded_at_ms": crate::helpers::RECORDED_AT_MS,
        "signature_status": "not_verified",
        "actions": rendered_actions,
    }))
}

pub fn build_expected_operations(
    repository: &git2::Repository,
    specs: &[OperationSpec<'_>],
) -> crate::helpers::TestResult<std::collections::BTreeMap<String, serde_json::Value>> {
    let mut table = std::collections::BTreeMap::new();
    for spec in specs {
        if table.len() >= MAX_OPERATIONS {
            return Err("expected operation map limit exceeded".into());
        }
        let rendered = expected_operation(repository, spec)?;
        let _previous = table.insert(spec.id.to_string(), rendered);
    }
    Ok(table)
}
