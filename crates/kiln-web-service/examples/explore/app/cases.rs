//! Exploration catalog items, recipe hashing, and exact case resolution.

#[derive(serde::Serialize, Clone)]
pub(crate) struct PresentationRequirements {
    pub(crate) theme: String,
    pub(crate) density: String,
    pub(crate) viewport: String,
    pub(crate) themes: Vec<String>,
    pub(crate) densities: Vec<String>,
    pub(crate) viewports: Vec<String>,
}

#[derive(serde::Serialize, Clone)]
pub(crate) struct InteractionRequirements {
    #[serde(rename = "keyboard")]
    pub(crate) is_keyboard: bool,
    #[serde(rename = "narrow")]
    pub(crate) is_narrow: bool,
    #[serde(rename = "dark")]
    pub(crate) is_dark: bool,
}

#[derive(serde::Serialize, Clone)]
pub(crate) struct RecipeIdentity {
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) revision: String,
}

#[derive(Clone)]
pub(crate) struct NamedEntry {
    pub(crate) case_id: String,
    pub(crate) recipe: (String, String),
    pub(crate) presentation: PresentationRequirements,
    pub(crate) interaction: InteractionRequirements,
    pub(crate) subjects: Vec<(String, String)>,
    pub(crate) seeder_source: Vec<u8>,
}

#[derive(serde::Serialize, Clone)]
pub(crate) struct Example {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) case_id: Option<String>,
    pub(crate) title: String,
    pub(crate) href: String,
    pub(crate) detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) recipe: Option<RecipeIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) source_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) presentation: Option<PresentationRequirements>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) interaction: Option<InteractionRequirements>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) subjects: std::collections::BTreeMap<String, String>,
}

pub(crate) struct ResolutionQuery<'a> {
    pub(crate) case_id: &'a str,
    pub(crate) recipe: &'a str,
    pub(crate) workspace: &'a str,
}

pub(crate) fn default_presentation() -> PresentationRequirements {
    PresentationRequirements {
        theme: "system".into(),
        density: "comfortable".into(),
        viewport: "wide".into(),
        themes: vec!["light".into(), "dark".into(), "system".into()],
        densities: vec!["comfortable".into(), "compact".into()],
        viewports: vec!["narrow".into(), "wide".into()],
    }
}

pub(crate) fn full_interaction() -> InteractionRequirements {
    InteractionRequirements {
        is_keyboard: true,
        is_narrow: true,
        is_dark: true,
    }
}

fn explorer_source_bytes() -> Vec<u8> {
    let slices: &[&[u8]] = &[
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/explore.rs")),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/explore/pipeline/auto.rs"
        )),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/explore/state/camp/seed.rs"
        )),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/explore/pipeline/seed/mod.rs"
        )),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/explore/state/atom/mod.rs"
        )),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/explore/pipeline/mod.rs"
        )),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/explore/state/critique/changes.rs"
        )),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/explore/state/work/seed.rs"
        )),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/explore/pipeline/hb.rs"
        )),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/explore/index.html"
        )),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/explore/index.js"
        )),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/explore/example.css"
        )),
    ];
    slices.concat()
}

fn hash_named_entry(entry: &NamedEntry) -> String {
    let (recipe_id, recipe_version) = &entry.recipe;
    let mut hasher = blake3::Hasher::new();
    let mut update_field = |bytes: &[u8]| {
        let mut len_bytes = [0_u8; 8];
        let src = bytes.len().to_be_bytes();
        let offset = len_bytes.len().saturating_sub(src.len());
        if let Some(dst) = len_bytes.get_mut(offset..)
            && let Some(tail) = src.get(src.len().saturating_sub(dst.len())..)
        {
            dst.copy_from_slice(tail);
        }
        hasher.update(&len_bytes);
        hasher.update(bytes);
    };
    update_field(entry.case_id.as_bytes());
    update_field(recipe_id.as_bytes());
    update_field(recipe_version.as_bytes());
    update_field(entry.presentation.theme.as_bytes());
    update_field(entry.presentation.density.as_bytes());
    update_field(entry.presentation.viewport.as_bytes());
    for value in &entry.presentation.themes {
        update_field(value.as_bytes());
    }
    for value in &entry.presentation.densities {
        update_field(value.as_bytes());
    }
    for value in &entry.presentation.viewports {
        update_field(value.as_bytes());
    }
    update_field(if entry.interaction.is_keyboard {
        b"1"
    } else {
        b"0"
    });
    update_field(if entry.interaction.is_narrow {
        b"1"
    } else {
        b"0"
    });
    update_field(if entry.interaction.is_dark {
        b"1"
    } else {
        b"0"
    });
    update_field(&entry.seeder_source);
    hasher.finalize().to_hex().to_string()
}

impl Example {
    pub(crate) fn new(
        title: impl Into<String>,
        href: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            case_id: None,
            title: title.into(),
            href: href.into(),
            detail: detail.into(),
            recipe: None,
            source_revision: None,
            presentation: None,
            interaction: None,
            subjects: std::collections::BTreeMap::new(),
        }
    }

    pub(crate) fn named(
        entry: NamedEntry,
        title: impl Into<String>,
        href: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        let (recipe_id, recipe_version) = &entry.recipe;
        let recipe_revision = hash_named_entry(&entry);
        let source_revision = blake3::hash(&explorer_source_bytes()).to_hex().to_string();
        let subjects: std::collections::BTreeMap<String, String> =
            entry.subjects.iter().cloned().collect();
        Self {
            case_id: Some(entry.case_id.clone()),
            title: title.into(),
            href: href.into(),
            detail: detail.into(),
            recipe: Some(RecipeIdentity {
                id: recipe_id.clone(),
                version: recipe_version.clone(),
                revision: recipe_revision,
            }),
            source_revision: Some(source_revision),
            presentation: Some(entry.presentation),
            interaction: Some(entry.interaction),
            subjects,
        }
    }
}

pub(crate) fn is_valid_entry_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'.' || byte == b'-'
        })
}

pub(crate) fn is_valid_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

// r[impl kiln.web.exploration.cases.resolution] Unknown cases are 404; moved recipes and other workspaces are 409.
pub(crate) fn resolve_entry(
    examples: &[Example],
    workspace_id: &str,
    query: &ResolutionQuery<'_>,
) -> std::result::Result<serde_json::Value, (u16, &'static str)> {
    if !is_valid_entry_id(query.case_id)
        || !is_valid_hex64(query.recipe)
        || !is_valid_hex64(query.workspace)
    {
        return Err((400, "Malformed case resolution input"));
    }
    if query.workspace != workspace_id {
        return Err((409, "Example case belongs to a different workspace"));
    }
    let example = examples
        .iter()
        .find(|example| example.case_id.as_deref() == Some(query.case_id))
        .ok_or((404, "Unknown exploration case"))?;
    let recipe_identity = example
        .recipe
        .as_ref()
        .ok_or((404, "Exploration case has no recipe"))?;
    if query.recipe != recipe_identity.revision {
        return Err((409, "Recipe revision moved or removed"));
    }
    Ok(serde_json::json!({
        "workspace": workspace_id,
        "case_id": example.case_id,
        "recipe": recipe_identity,
        "source_revision": example.source_revision,
        "subjects": example.subjects,
        "route": example.href,
        "synthetic": true,
    }))
}
