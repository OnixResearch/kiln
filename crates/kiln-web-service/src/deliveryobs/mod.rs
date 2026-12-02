//! Read-only projection of an explicitly configured deployment owner's export.
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;

pub(crate) const SCHEMA: &str = "kiln.delivery-environments.v1";
const MAX_BYTES: u64 = 128 * 1024;
const MAX_ROWS: usize = 128;
const FRESH_MS: u64 = 5 * 60 * 1000;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    schema: String,
    observations: Vec<Observation>,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    environment: String,
    service: String,
    owner: String,
    intended_revision: Option<String>,
    observed_revision: Option<String>,
    rollback_revision: Option<String>,
    observed_at_ms: u64,
    health: Health,
    blocker: Option<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Health {
    Healthy,
    Degraded,
    Unhealthy,
    Unknown,
}

fn label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-:/".contains(&byte))
}

fn revision(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Pure projection of raw export bytes into the versioned delivery-environments JSON view.
pub(crate) fn project(input: &[u8], now_ms: u64) -> Result<serde_json::Value, &'static str> {
    let export: Export =
        serde_json::from_slice(input).map_err(|_| "delivery_observation_invalid")?;
    let mut seen = std::collections::BTreeSet::new();
    if export.schema != SCHEMA
        || export.observations.len() > MAX_ROWS
        || export.observations.iter().any(|row| {
            !label(&row.environment)
                || !label(&row.service)
                || !label(&row.owner)
                || !seen.insert((row.environment.as_str(), row.service.as_str()))
                || [
                    &row.intended_revision,
                    &row.observed_revision,
                    &row.rollback_revision,
                ]
                .into_iter()
                .flatten()
                .any(|id| !revision(id))
                || row.blocker.as_ref().is_some_and(|value| {
                    value.is_empty() || value.len() > 512 || value.chars().any(char::is_control)
                })
        })
    {
        return Err("delivery_observation_invalid");
    }
    let observations: Vec<_> = export
        .observations
        .into_iter()
        .map(|row| {
            let is_fresh = now_ms
                .checked_sub(row.observed_at_ms)
                .is_some_and(|age| age <= FRESH_MS);
            let freshness = if is_fresh { "fresh" } else { "stale" };
            let mut value = serde_json::json!(row);
            if let Some(object) = value.as_object_mut() {
                object.insert("freshness".to_owned(), serde_json::json!(freshness));
            }
            value
        })
        .collect();
    Ok(serde_json::json!({
        "schema": SCHEMA,
        "configured": true,
        "observations": observations
    }))
}

/// Read and project the explicitly configured deployment owner's export file.
pub(crate) fn read(
    path: Option<&std::path::Path>,
    now_ms: u64,
) -> Result<serde_json::Value, &'static str> {
    let Some(path) = path else {
        return Ok(serde_json::json!({
            "schema": SCHEMA,
            "configured": false,
            "observations": []
        }));
    };
    if !path.is_absolute() {
        return Err("delivery_observation_invalid");
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "delivery_observation_unavailable")?;
    let meta = file
        .metadata()
        .map_err(|_| "delivery_observation_unavailable")?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Err("delivery_observation_invalid");
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "delivery_observation_unavailable")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("delivery_observation_invalid");
    }
    project(&bytes, now_ms)
}

#[cfg(test)]
mod tests {
    #[test]
    fn deployment_readback_never_borrows_desired_or_other_target()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut export = serde_json::json!({
            "schema": super::SCHEMA,
            "observations": [{
                "environment": "production",
                "service": "kiln",
                "owner": "onixos",
                "intended_revision": "a".repeat(40),
                "observed_revision": null,
                "rollback_revision": null,
                "observed_at_ms": 1,
                "health": "unknown",
                "blocker": "Host claim in use"
            }]
        });
        let fresh = super::project(&serde_json::to_vec(&export)?, 100)?;
        assert_eq!(fresh.pointer("/configured"), Some(&serde_json::json!(true)));
        assert_eq!(
            fresh.pointer("/observations/0/freshness"),
            Some(&serde_json::json!("fresh"))
        );
        assert!(
            fresh
                .pointer("/observations/0/observed_revision")
                .is_some_and(serde_json::Value::is_null)
        );

        let stale = super::project(&serde_json::to_vec(&export)?, super::FRESH_MS + 2)?;
        assert!(
            stale
                .pointer("/observations/0/observed_revision")
                .is_some_and(serde_json::Value::is_null)
        );
        assert_eq!(
            stale.pointer("/observations/0/freshness"),
            Some(&serde_json::json!("stale"))
        );

        let duplicate = export
            .pointer("/observations/0")
            .cloned()
            .ok_or("missing observation")?;
        if let Some(rows) = export
            .get_mut("observations")
            .and_then(serde_json::Value::as_array_mut)
        {
            rows.push(duplicate);
        }
        assert_eq!(
            super::project(&serde_json::to_vec(&export)?, 1),
            Err("delivery_observation_invalid")
        );
        Ok(())
    }

    #[test]
    fn unconfigured_and_invalid_exports_fail_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let empty = super::read(None, 1_000)?;
        assert_eq!(empty.get("schema"), Some(&serde_json::json!(super::SCHEMA)));
        assert_eq!(empty.get("configured"), Some(&serde_json::json!(false)));
        assert_eq!(empty.get("observations"), Some(&serde_json::json!([])));

        assert_eq!(
            super::read(Some(std::path::Path::new("relative/export.json")), 1_000),
            Err("delivery_observation_invalid")
        );
        assert_eq!(
            super::project(br#"{"schema":"wrong","observations":[]}"#, 1_000),
            Err("delivery_observation_invalid")
        );
        assert_eq!(
            super::project(
                &serde_json::to_vec(&serde_json::json!({
                    "schema": super::SCHEMA,
                    "observations": [{
                        "environment": "prod",
                        "service": "kiln",
                        "owner": "onixos",
                        "intended_revision": "not-hex",
                        "observed_revision": null,
                        "rollback_revision": null,
                        "observed_at_ms": 1,
                        "health": "healthy",
                        "blocker": null
                    }]
                }))?,
                1_000
            ),
            Err("delivery_observation_invalid")
        );
        Ok(())
    }
}
