pub(super) const SCHEMA: &str = "lattice.source-edit.v1";
const MAX_MEMBER_BYTES: usize = 48 * 1024;
pub(super) const MAX_BROWSER_REQUEST: usize = 6 * MAX_MEMBER_BYTES + 4096;

#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Inspect {
        workflow: String,
    },
    View {
        workflow: String,
        expected_head: String,
        draft_id: String,
        member: String,
    },
    Save {
        workflow: String,
        expected_head: String,
        draft_id: String,
        member: String,
        #[serde(deserialize_with = "required_draft")]
        expected_draft: ExpectedDraft,
        content: String,
    },
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(transparent)]
pub(crate) struct ExpectedDraft(pub(crate) Option<String>);

fn required_draft<'de, D: serde::Deserializer<'de>>(decoder: D) -> Result<ExpectedDraft, D::Error> {
    <ExpectedDraft as serde::Deserialize>::deserialize(decoder)
}

impl Request {
    pub(super) fn workflow(&self) -> &str {
        match self {
            Self::Inspect { workflow }
            | Self::View { workflow, .. }
            | Self::Save { workflow, .. } => workflow,
        }
    }

    pub(crate) fn encode(&self) -> Option<Vec<u8>> {
        let mut value = serde_json::json!({"schema": SCHEMA, "workflow": self.workflow()});
        let object = value.as_object_mut()?;
        let (action, common) = match self {
            Self::Inspect { .. } => ("inspect", None),
            Self::View {
                expected_head,
                draft_id,
                member,
                ..
            } => ("view", Some((expected_head, draft_id, member))),
            Self::Save {
                expected_head,
                draft_id,
                member,
                expected_draft,
                content,
                ..
            } => {
                if content.len() > MAX_MEMBER_BYTES
                    || expected_draft.0.as_ref().is_some_and(|s| !digest(s))
                {
                    return None;
                }
                object.insert(
                    "expected_draft".to_owned(),
                    serde_json::json!(expected_draft),
                );
                object.insert("bytes".to_owned(), serde_json::json!(content.as_bytes()));
                ("save", Some((expected_head, draft_id, member)))
            }
        };
        object.insert("action".to_owned(), serde_json::json!(action));
        if let Some((head, draft, member)) = common {
            if !digest(head) || !identifier(draft) || !logical_member(member) {
                return None;
            }
            object.insert("expected_head".to_owned(), serde_json::json!(head));
            object.insert("draft_id".to_owned(), serde_json::json!(draft));
            object.insert("member".to_owned(), serde_json::json!(member));
        }
        serde_json::to_vec(&value).ok()
    }

    pub(crate) fn admit_response(&self, mut value: serde_json::Value) -> Option<serde_json::Value> {
        if value.get("schema").and_then(serde_json::Value::as_str) != Some(SCHEMA)
            || value.get("workflow").and_then(serde_json::Value::as_str) != Some(self.workflow())
            || !value.get("head").is_some_and(valid_digest)
        {
            return None;
        }
        match self {
            Self::Inspect { .. } => admit_inspect(&value)?,
            Self::View {
                expected_head,
                draft_id,
                member,
                ..
            } => admit_view(&mut value, expected_head, draft_id, member)?,
            Self::Save {
                expected_head,
                draft_id,
                member,
                ..
            } => {
                if value.get("status").and_then(serde_json::Value::as_str) != Some("saved")
                    || !matches_member(&value, expected_head, draft_id, member)
                    || !value.get("draft_revision").is_some_and(valid_digest)
                    || !value
                        .get("receipt")
                        .is_some_and(serde_json::Value::is_object)
                {
                    return None;
                }
            }
        }
        Some(value)
    }
}

fn admit_inspect(value: &serde_json::Value) -> Option<()> {
    let source = value.get("source")?;
    if value.get("status").and_then(serde_json::Value::as_str) != Some("inspected") {
        return None;
    }
    if !source.is_null() {
        let entry = source.get("entry")?.as_str()?;
        let members = source.get("members")?.as_array()?;
        if !source.get("source_revision").is_some_and(valid_digest)
            || members.len() > 1024
            || !logical_member(entry)
            || !members.iter().any(|m| m == entry)
            || !members
                .iter()
                .all(|m| m.as_str().is_some_and(logical_member))
        {
            return None;
        }
    }
    Some(())
}

fn admit_view(
    value: &mut serde_json::Value,
    expected_head: &str,
    draft_id: &str,
    member: &str,
) -> Option<()> {
    let draft_rev = value.get("draft_revision")?;
    if value.get("status").and_then(serde_json::Value::as_str) != Some("viewed")
        || !matches_member(value, expected_head, draft_id, member)
        || !(draft_rev.is_null() || valid_digest(draft_rev))
    {
        return None;
    }
    let bytes: Vec<u8> = serde_json::from_value(value.as_object_mut()?.remove("bytes")?).ok()?;
    if bytes.len() > MAX_MEMBER_BYTES {
        return None;
    }
    value.as_object_mut()?.insert(
        "content".to_owned(),
        serde_json::json!(String::from_utf8(bytes).ok()?),
    );
    Some(())
}

pub(super) fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn logical_member(s: &str) -> bool {
    s.len() <= 512
        && !s.contains('\\')
        && !s.chars().any(char::is_control)
        && s.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_digest(v: &serde_json::Value) -> bool {
    v.as_str().is_some_and(digest)
}

fn matches_member(v: &serde_json::Value, head: &str, draft: &str, member: &str) -> bool {
    v.get("head").and_then(serde_json::Value::as_str) == Some(head)
        && v.get("draft_id").and_then(serde_json::Value::as_str) == Some(draft)
        && v.get("member").and_then(serde_json::Value::as_str) == Some(member)
        && v.get("source_revision").is_some_and(valid_digest)
}
