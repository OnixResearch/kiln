//! COB inventory row extraction from native Git root commits.

pub(super) const MAX_ACTIONS: usize = 128;
const MAX_TITLE_CHARS: usize = 256;
const MAX_EXCERPT_CHARS: usize = 180;
const MAX_EXCERPT_BYTES: usize = 8192;

#[derive(Debug, serde::Serialize)]
pub(super) struct Object {
    pub id: String,
    pub repository: String,
    pub repository_label: String,
    pub repository_id: String,
    pub type_name: String,
    pub object_id: String,
    pub title: String,
    // Search the original summary when a recorded content title replaces it.
    #[serde(skip)]
    pub root_summary: Option<String>,
    pub excerpt: String,
    pub author: String,
    pub recorded_at_ms: i64,
    pub ref_tips: Vec<super::git::RefTip>,
}

fn metadata_text(value: &serde_json::Value, maximum: usize) -> Option<String> {
    let normalized: String = value
        .as_str()?
        .split_whitespace()
        .enumerate()
        .flat_map(|(index, word)| {
            let separator = if index == 0 { "" } else { " " };
            separator.chars().chain(word.chars())
        })
        .take(maximum)
        .collect();
    (!normalized.is_empty()).then_some(normalized)
}

fn extract_title(candidate: &serde_json::Value) -> Option<String> {
    if let Some(title) = candidate
        .get("artifacts")
        .and_then(|artifacts| artifacts.get("title"))
        .and_then(|value| metadata_text(value, MAX_TITLE_CHARS))
    {
        return Some(title);
    }
    for key in [
        "title",
        "change_id",
        "document_id",
        "obligation_id",
        "decision_id",
        "exception_id",
    ] {
        if let Some(title) = candidate
            .get(key)
            .and_then(|value| metadata_text(value, MAX_TITLE_CHARS))
        {
            return Some(title);
        }
    }
    None
}

fn extract_excerpt(candidate: &serde_json::Value) -> Option<String> {
    for key in ["body", "description", "message", "summary", "name", "title"] {
        if let Some(excerpt) = candidate
            .get(key)
            .and_then(|value| metadata_text(value, MAX_EXCERPT_CHARS))
        {
            return Some(excerpt);
        }
    }
    None
}

fn scan_value_metadata(
    value: &serde_json::Value,
    title: &mut Option<String>,
    excerpt: &mut Option<String>,
) {
    for candidate in std::iter::once(value).chain(
        ["state", "payload", "object"]
            .into_iter()
            .filter_map(|key| value.get(key)),
    ) {
        if title.is_none() {
            *title = extract_title(candidate);
        }
        if excerpt.is_none() {
            *excerpt = extract_excerpt(candidate);
        }
    }
}

/// Root content only: later edits require the producer's reducer, not this reader.
fn root_metadata(repository: &git2::Repository, tree: &git2::Tree<'_>) -> (Option<String>, String) {
    let mut title = None;
    let mut excerpt = None;
    let mut remaining = MAX_EXCERPT_BYTES;
    for index in 0..MAX_ACTIONS {
        let Some(entry) = tree.get_name(&index.to_string()) else {
            break;
        };
        let Ok(bytes) = super::git::blob(repository, &entry, remaining) else {
            continue;
        };
        remaining = remaining.saturating_sub(bytes.size());
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes.content()) else {
            continue;
        };
        scan_value_metadata(&value, &mut title, &mut excerpt);
        if title.is_some() && excerpt.is_some() {
            break;
        }
    }
    (title, excerpt.unwrap_or_else(String::new))
}

pub(super) fn row(
    repository: &git2::Repository,
    policy: &super::RepositoryPolicy,
    type_name: String,
    object_id: String,
    ref_tips: Vec<super::git::RefTip>,
) -> Result<Object, ()> {
    let root = super::git::commit(repository, git2::Oid::from_str(&object_id).map_err(|_| ())?)?;
    let tree = super::git::tree(repository, &root)?;
    super::git::manifest(repository, &tree, &type_name)?;
    let (recorded_title, excerpt) = root_metadata(repository, &tree);
    let summary = root.summary().map_err(|_| ())?.ok_or(())?;
    let root_summary = recorded_title
        .as_ref()
        .map(|_| summary.chars().take(MAX_TITLE_CHARS).collect());
    let title = match recorded_title {
        Some(title) => title,
        None => summary.chars().take(MAX_TITLE_CHARS).collect(),
    };
    let author = root.author();
    let author = format!(
        "{} <{}>",
        author.name().unwrap_or(""),
        author.email().unwrap_or("")
    )
    .chars()
    .take(MAX_TITLE_CHARS)
    .collect();
    let recorded_at_ms = root.time().seconds().saturating_mul(1000);
    let id = crate::engine::identity(&(
        "kiln.web-cob-object.v1",
        &policy.repository_id,
        &type_name,
        &object_id,
    ))
    .map_err(|_| ())?
    .as_str()
    .to_owned();
    Ok(Object {
        id,
        repository: policy.id.clone(),
        repository_label: policy.label.clone(),
        repository_id: policy.repository_id.clone(),
        type_name,
        object_id,
        title,
        root_summary,
        excerpt,
        author,
        recorded_at_ms,
        ref_tips,
    })
}

// r[impl kiln.dashboard.cobs.read]
pub(super) fn inventory(policy: &super::RepositoryPolicy) -> Result<Vec<Object>, ()> {
    let repository = super::git::open(policy)?;
    super::git::scan(&repository)?
        .into_iter()
        .map(|((type_name, object_id), tips)| row(&repository, policy, type_name, object_id, tips))
        .collect()
}
