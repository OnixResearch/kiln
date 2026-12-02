//! Linear issue blocker and relation connection decoding.

pub(super) fn parse_blockers(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> kiln_provider_api::PortResult<Vec<crate::intake::LinearBlockerRef>> {
    let mut collector = BlockerCollector::new();
    collector.collect_direct(obj)?;
    collector.collect_inverse(obj)?;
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

    fn collect_direct(
        &mut self,
        obj: &serde_json::Map<String, serde_json::Value>,
    ) -> kiln_provider_api::PortResult<()> {
        for entry in extract_connection_nodes(obj.get("relations"), "issue.relations")? {
            self.bump("issue.relations", "Linear issue relations exceed bound")?;
            let rel = entry.as_object().ok_or_else(|| {
                crate::domain(
                    "linear_issue_relations",
                    "issue.relations",
                    "Linear relation node must be an object",
                )
            })?;
            let rel_type = rel
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if matches!(rel_type, "blockedBy" | "blocked_by") {
                let related = rel
                    .get("relatedIssue")
                    .and_then(serde_json::Value::as_object)
                    .ok_or_else(|| {
                        crate::domain(
                            "linear_issue_relations",
                            "issue.relations.relatedIssue",
                            "blockedBy relation is missing relatedIssue",
                        )
                    })?;
                self.blockers.push(parse_blocker_issue_object(related)?);
            }
        }
        Ok(())
    }

    fn collect_inverse(
        &mut self,
        obj: &serde_json::Map<String, serde_json::Value>,
    ) -> kiln_provider_api::PortResult<()> {
        for entry in
            extract_connection_nodes(obj.get("inverseRelations"), "issue.inverseRelations")?
        {
            self.bump(
                "issue.inverseRelations",
                "Linear issue inverseRelations exceed bound",
            )?;
            let rel = entry.as_object().ok_or_else(|| {
                crate::domain(
                    "linear_issue_relations",
                    "issue.inverseRelations",
                    "Linear inverseRelation node must be an object",
                )
            })?;
            if rel.get("type").and_then(serde_json::Value::as_str) == Some("blocks") {
                let source_issue = rel
                    .get("issue")
                    .and_then(serde_json::Value::as_object)
                    .ok_or_else(|| {
                        crate::domain(
                            "linear_issue_relations",
                            "issue.inverseRelations.issue",
                            "blocks inverseRelation is missing issue",
                        )
                    })?;
                self.blockers
                    .push(parse_blocker_issue_object(source_issue)?);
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
