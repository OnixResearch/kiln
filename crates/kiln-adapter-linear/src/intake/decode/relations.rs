//! Linear issue blocker and relation connection decoding.

struct RelationSpec<'a> {
    connection_key: &'a str,
    connection_field: &'a str,
    bound_err: &'a str,
    node_err: &'a str,
    allowed_types: &'a [&'a str],
    target_key: &'a str,
    target_field: &'a str,
    missing_target_err: &'a str,
}

pub(super) fn parse_blockers(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> kiln_provider_api::PortResult<Vec<crate::intake::LinearBlockerRef>> {
    let mut collector = BlockerCollector::new();
    collector.collect_relations(
        obj,
        RelationSpec {
            connection_key: "relations",
            connection_field: "issue.relations",
            bound_err: "Linear issue relations exceed bound",
            node_err: "Linear relation node must be an object",
            allowed_types: &["blockedBy", "blocked_by"],
            target_key: "relatedIssue",
            target_field: "issue.relations.relatedIssue",
            missing_target_err: "blockedBy relation is missing relatedIssue",
        },
    )?;
    collector.collect_relations(
        obj,
        RelationSpec {
            connection_key: "inverseRelations",
            connection_field: "issue.inverseRelations",
            bound_err: "Linear issue inverseRelations exceed bound",
            node_err: "Linear inverseRelation node must be an object",
            allowed_types: &["blocks"],
            target_key: "issue",
            target_field: "issue.inverseRelations.issue",
            missing_target_err: "blocks inverseRelation is missing issue",
        },
    )?;
    collector.collect_snapshot(obj)?;
    Ok(collector.into_sorted())
}

struct BlockerCollector {
    blockers: Vec<crate::intake::LinearBlockerRef>,
    count: usize,
}

impl BlockerCollector {
    fn new() -> Self {
        Self {
            blockers: Vec::with_capacity(crate::intake::MAX_ISSUE_RELATIONS),
            count: 0,
        }
    }

    fn bump(&mut self, field: &str, message: &str) -> kiln_provider_api::PortResult<()> {
        self.count += 1;
        if self.count > crate::intake::MAX_ISSUE_RELATIONS {
            return Err(crate::domain("linear_issue_relations", field, message));
        }
        Ok(())
    }

    fn collect_relations(
        &mut self,
        obj: &serde_json::Map<String, serde_json::Value>,
        spec: RelationSpec<'_>,
    ) -> kiln_provider_api::PortResult<()> {
        for entry in extract_connection_nodes(obj.get(spec.connection_key), spec.connection_field)?
        {
            self.bump(spec.connection_field, spec.bound_err)?;
            let rel = entry.as_object().ok_or_else(|| {
                crate::domain(
                    "linear_issue_relations",
                    spec.connection_field,
                    spec.node_err,
                )
            })?;
            let rel_type = rel
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if spec.allowed_types.contains(&rel_type) {
                let target = rel
                    .get(spec.target_key)
                    .and_then(serde_json::Value::as_object)
                    .ok_or_else(|| {
                        crate::domain(
                            "linear_issue_relations",
                            spec.target_field,
                            spec.missing_target_err,
                        )
                    })?;
                self.blockers.push(parse_blocker_issue_object(target)?);
            }
        }
        Ok(())
    }

    fn collect_snapshot(
        &mut self,
        obj: &serde_json::Map<String, serde_json::Value>,
    ) -> kiln_provider_api::PortResult<()> {
        for entry in extract_connection_nodes(obj.get("blockedBy"), "issue.blockedBy")? {
            self.bump("issue.blockedBy", "Linear issue blockedBy exceeds bound")?;
            match entry {
                serde_json::Value::String(id) => {
                    self.blockers.push(crate::intake::LinearBlockerRef {
                        identifier: id.clone(),
                        state_type: None,
                    })
                }
                serde_json::Value::Object(blocker_obj) => {
                    self.blockers.push(parse_blocker_issue_object(blocker_obj)?);
                }
                _ => {
                    return Err(crate::domain(
                        "linear_issue_relations",
                        "issue.blockedBy",
                        "Linear blockedBy entry must be a string identifier or issue object",
                    ));
                }
            }
        }
        Ok(())
    }

    fn into_sorted(mut self) -> Vec<crate::intake::LinearBlockerRef> {
        self.blockers.sort();
        self.blockers.dedup();
        self.blockers
    }
}

fn extract_connection_nodes<'a>(
    value: Option<&'a serde_json::Value>,
    field: &str,
) -> kiln_provider_api::PortResult<&'a [serde_json::Value]> {
    match value {
        None | Some(serde_json::Value::Null) => Ok(&[]),
        Some(serde_json::Value::Array(arr)) => Ok(arr.as_slice()),
        Some(serde_json::Value::Object(obj)) => obj
            .get("nodes")
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| {
                crate::domain(
                    "linear_issue_relations",
                    field,
                    "Linear relation connection must contain a nodes array",
                )
            }),
        Some(_) => Err(crate::domain(
            "linear_issue_relations",
            field,
            "Linear relation field must be a GraphQL connection or array",
        )),
    }
}

fn parse_blocker_issue_object(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> kiln_provider_api::PortResult<crate::intake::LinearBlockerRef> {
    let identifier = super::required_string(obj, "identifier", "issue.blockedBy.identifier")?;
    let state_type = match obj.get("state") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Object(state_obj)) => state_obj
            .get("type")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned),
        Some(serde_json::Value::String(state_type)) => Some(state_type.clone()),
        Some(_) => {
            return Err(crate::domain(
                "linear_issue_relations",
                "issue.blockedBy.state",
                "Linear blocker state is malformed",
            ));
        }
    };
    Ok(crate::intake::LinearBlockerRef {
        identifier,
        state_type,
    })
}
