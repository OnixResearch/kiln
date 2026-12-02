pub(crate) const WORKSPACE_SCHEMA_V1: &str = "kiln.factory-workspace.v1";
pub(crate) const MAX_BYTES: usize = 1_048_576;
const MAX_REFERENCED_PATHS: usize = 256;
const TOP_LEVEL_OPTIONAL_PATHS: [&str; 3] = ["access", "sources", "fleet"];
const NESTED_PATH_SECTIONS: [&str; 4] = ["ci", "review", "cairn", "observations"];

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ReferencedPath {
    pub(crate) field: String,
    pub(crate) path: std::path::PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ValidatedWorkspace {
    pub(crate) profile: std::path::PathBuf,
    pub(crate) referenced_paths: Vec<ReferencedPath>,
}

struct PathCollector {
    entries: Vec<ReferencedPath>,
}

impl PathCollector {
    fn new(profile: std::path::PathBuf) -> Self {
        let mut entries = Vec::with_capacity(MAX_REFERENCED_PATHS.min(16));
        entries.push(ReferencedPath {
            field: "profile".to_owned(),
            path: profile,
        });
        Self { entries }
    }

    fn push_bounded(&mut self, entry: ReferencedPath) -> Result<(), String> {
        if self.entries.len() >= MAX_REFERENCED_PATHS {
            return Err(format!(
                "kiln.json references more than {MAX_REFERENCED_PATHS} paths"
            ));
        }
        self.entries.push(entry);
        Ok(())
    }

    fn collect_top_level_paths(
        &mut self,
        object: &serde_json::Map<String, serde_json::Value>,
        base_dir: &std::path::Path,
    ) -> Result<(), String> {
        for key in TOP_LEVEL_OPTIONAL_PATHS {
            if let Some(entry) = object.get(key)
                && !entry.is_null()
            {
                let text = entry
                    .as_str()
                    .ok_or_else(|| format!("kiln.json '{key}' must be a path string"))?;
                self.push_bounded(ReferencedPath {
                    field: key.to_owned(),
                    path: resolve_path(base_dir, text, key)?,
                })?;
            }
        }
        Ok(())
    }

    fn collect_nested_section_paths(
        &mut self,
        object: &serde_json::Map<String, serde_json::Value>,
        base_dir: &std::path::Path,
    ) -> Result<(), String> {
        for section in NESTED_PATH_SECTIONS {
            if let Some(entry) = object.get(section)
                && !entry.is_null()
            {
                let sub = entry
                    .as_object()
                    .ok_or_else(|| format!("kiln.json '{section}' must be an object"))?;
                for (key, value) in sub {
                    if value.is_null() {
                        continue;
                    }
                    let field_name = format!("{section}.{key}");
                    for item in collect_field_paths(&field_name, value, base_dir)? {
                        self.push_bounded(item)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn collect_repository_roots(
        &mut self,
        object: &serde_json::Map<String, serde_json::Value>,
        base_dir: &std::path::Path,
    ) -> Result<(), String> {
        let Some(roots) = object.get("repository_roots") else {
            return Ok(());
        };
        if roots.is_null() {
            return Ok(());
        }
        let items = roots.as_array().ok_or_else(|| {
            "kiln.json 'repository_roots' must be an array of path strings".to_owned()
        })?;
        for (index, item) in items.iter().enumerate() {
            let field_name = format!("repository_roots[{index}]");
            let text = item
                .as_str()
                .ok_or_else(|| format!("kiln.json '{field_name}' must be a path string"))?;
            self.push_bounded(ReferencedPath {
                field: field_name.clone(),
                path: resolve_path(base_dir, text, &field_name)?,
            })?;
        }
        Ok(())
    }
}

/// Purely validate a `kiln.json` (`kiln.factory-workspace.v1`) payload and
/// collect every referenced path resolved relative to `base_dir`.
pub(crate) fn validate_workspace(
    raw: &str,
    base_dir: &std::path::Path,
) -> Result<ValidatedWorkspace, String> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|error| format!("invalid kiln.json JSON: {error}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "kiln.json must be a JSON object".to_owned())?;
    verify_schema(object)?;

    let profile_raw = object
        .get("profile")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "kiln.json missing required string 'profile' field".to_owned())?;
    let profile = resolve_path(base_dir, profile_raw, "profile")?;

    let mut collector = PathCollector::new(profile.clone());
    collector.collect_top_level_paths(object, base_dir)?;
    collector.collect_nested_section_paths(object, base_dir)?;
    collector.collect_repository_roots(object, base_dir)?;

    Ok(ValidatedWorkspace {
        profile,
        referenced_paths: collector.entries,
    })
}

fn verify_schema(object: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let schema = object
        .get("schema")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "kiln.json missing string 'schema' field".to_owned())?;
    if schema != WORKSPACE_SCHEMA_V1 {
        return Err(format!(
            "unsupported kiln.json schema '{schema}' (expected '{WORKSPACE_SCHEMA_V1}')"
        ));
    }
    Ok(())
}

fn collect_field_paths(
    field_name: &str,
    value: &serde_json::Value,
    base_dir: &std::path::Path,
) -> Result<Vec<ReferencedPath>, String> {
    if let Some(text) = value.as_str() {
        return Ok(vec![ReferencedPath {
            field: field_name.to_owned(),
            path: resolve_path(base_dir, text, field_name)?,
        }]);
    }
    if let Some(items) = value.as_array() {
        let mut collected = Vec::with_capacity(items.len().min(MAX_REFERENCED_PATHS));
        for (index, item) in items.iter().enumerate() {
            if collected.len() >= MAX_REFERENCED_PATHS {
                return Err(format!(
                    "kiln.json references more than {MAX_REFERENCED_PATHS} paths"
                ));
            }
            let indexed_field = format!("{field_name}[{index}]");
            let text = item
                .as_str()
                .ok_or_else(|| format!("kiln.json '{indexed_field}' must be a path string"))?;
            collected.push(ReferencedPath {
                field: indexed_field.clone(),
                path: resolve_path(base_dir, text, &indexed_field)?,
            });
        }
        return Ok(collected);
    }
    Err(format!(
        "kiln.json '{field_name}' must be a path string or array of path strings"
    ))
}

fn resolve_path(
    base_dir: &std::path::Path,
    raw: &str,
    field: &str,
) -> Result<std::path::PathBuf, String> {
    if raw.is_empty() || raw.trim().is_empty() {
        return Err(format!("kiln.json '{field}' path cannot be empty"));
    }
    if raw.chars().any(char::is_control) {
        return Err(format!(
            "kiln.json '{field}' path must not contain control characters"
        ));
    }
    let path = std::path::Path::new(raw);
    Ok(if path.is_absolute() || base_dir.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        base_dir.join(path)
    })
}
