//! Shared `--flag value` parsing helpers for Kiln implementer and intake CLIs.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::str::FromStr;

/// Parse repeatable `--flag value` pairs, rejecting positional arguments,
/// missing values, and duplicate flags.
pub fn parse_flags(values: Vec<String>) -> Result<BTreeMap<String, String>, String> {
    let mut flags = BTreeMap::new();
    let mut values = values.into_iter();
    while let Some(flag) = values.next() {
        if !flag.starts_with("--") {
            return Err(format!("unexpected argument {flag}"));
        }
        let value = values
            .next()
            .ok_or_else(|| format!("{flag} requires a value"))?;
        if flags.insert(flag.clone(), value).is_some() {
            return Err(format!("{flag} is repeated"));
        }
    }
    Ok(flags)
}

/// Extract a required absolute path flag value.
pub fn required_absolute_path(
    flags: &BTreeMap<String, String>,
    key: &str,
) -> Result<PathBuf, String> {
    let value = flags.get(key).ok_or_else(|| format!("{key} is required"))?;
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err(format!("{key} must be absolute"));
    }
    Ok(path)
}

/// Extract an optional absolute path flag value.
pub fn optional_absolute_path(
    flags: &BTreeMap<String, String>,
    key: &str,
) -> Result<Option<PathBuf>, String> {
    if !flags.contains_key(key) {
        return Ok(None);
    }
    required_absolute_path(flags, key).map(Some)
}

/// Extract a required strictly positive integer flag value.
pub fn required_positive<T>(flags: &BTreeMap<String, String>, key: &str) -> Result<T, String>
where
    T: FromStr + PartialOrd + Default,
{
    let value = flags.get(key).ok_or_else(|| format!("{key} is required"))?;
    value
        .parse::<T>()
        .ok()
        .filter(|parsed| *parsed > T::default())
        .ok_or_else(|| format!("{key} must be positive"))
}
