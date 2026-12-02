//! Parameter declarations, typed values, bindings, and resolution errors.

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamDeclaration {
    pub name: String,
    #[serde(rename = "type")]
    pub param_type: ParamType,
    pub required: bool,
    #[serde(
        default = "super::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub default: Option<ParamValue>,
    pub bindings: Vec<ParamBinding>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ParamType {
    Bool {},
    Integer { min: i64, max: i64 },
    Enum { values: Vec<String> },
    RelativePath { max_bytes: usize },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    Bool(bool),
    Integer(i64),
    Text(String),
}

impl ParamValue {
    pub fn render(&self) -> String {
        match self {
            Self::Bool(value) => value.to_string(),
            Self::Integer(value) => value.to_string(),
            Self::Text(value) => value.clone(),
        }
    }

    pub fn kind_tag(&self) -> &'static str {
        match self {
            Self::Bool(_) => "bool",
            Self::Integer(_) => "integer",
            Self::Text(_) => "text",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamBinding {
    pub node: String,
    pub shell_env: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedParams {
    pub identity: String,
    pub values: std::collections::BTreeMap<String, ParamValue>,
    pub env_bindings:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParamError {
    pub code: &'static str,
}
