use alloc::string::String;
use serde::{Deserialize, Serialize};

use crate::types::DEFAULT_MAX_ID_BYTES;

/// A named, versioned component: the evaluator, a source adapter or a generator.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentVersion {
    pub name: String,
    pub version: String,
}

impl ComponentVersion {
    #[must_use]
    pub fn is_admissible(&self) -> bool {
        valid_component_text(&self.name, DEFAULT_MAX_ID_BYTES)
            && valid_component_text(&self.version, DEFAULT_MAX_ID_BYTES)
    }
}

fn valid_component_text(value: &str, max_bytes: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_bytes && !value.chars().any(char::is_control)
}
