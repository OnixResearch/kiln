//! Bounded `#![no_std]` JSON value model shared by fleet and control-plane parsers.

mod scan;

/// Maximum JSON nesting depth accepted by the bounded `no_std` parser.
pub const MAX_JSON_DEPTH: usize = 64;
/// Maximum elements admitted in a single JSON array or object container.
pub(crate) const MAX_JSON_CONTAINER_ENTRIES: usize = 16_384;

#[derive(Debug)]
pub(crate) enum JsonValue {
    Null,
    Bool(bool),
    U64(u64),
    OtherNumber,
    Str(alloc::string::String),
    Array(alloc::vec::Vec<JsonValue>),
    Object(alloc::collections::BTreeMap<alloc::string::String, JsonValue>),
}

impl JsonValue {
    pub(crate) fn as_object(
        &self,
    ) -> Option<&alloc::collections::BTreeMap<alloc::string::String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            Self::Null
            | Self::Bool(_)
            | Self::U64(_)
            | Self::OtherNumber
            | Self::Str(_)
            | Self::Array(_) => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            Self::Null
            | Self::Bool(_)
            | Self::U64(_)
            | Self::OtherNumber
            | Self::Str(_)
            | Self::Object(_) => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            Self::Null
            | Self::Bool(_)
            | Self::U64(_)
            | Self::OtherNumber
            | Self::Array(_)
            | Self::Object(_) => None,
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::Null
            | Self::U64(_)
            | Self::OtherNumber
            | Self::Str(_)
            | Self::Array(_)
            | Self::Object(_) => None,
        }
    }

    pub(crate) fn as_u64(&self) -> Option<u64> {
        match self {
            Self::U64(n) => Some(*n),
            Self::Null
            | Self::Bool(_)
            | Self::OtherNumber
            | Self::Str(_)
            | Self::Array(_)
            | Self::Object(_) => None,
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&JsonValue> {
        self.as_object().and_then(|map| map.get(key))
    }

    pub(crate) fn pointer(&self, path: &str) -> Option<&JsonValue> {
        let rest = path.strip_prefix('/')?;
        let mut cursor = self;
        for segment in rest.split('/') {
            cursor = cursor.get(segment)?;
        }
        Some(cursor)
    }
}

pub(crate) fn parse_json(raw: &str) -> Result<JsonValue, ()> {
    scan::parse_root(raw)
}
