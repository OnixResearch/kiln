//! Read-only Git, Jujutsu, and Pijul repository observation backends.

pub(in crate::sources) mod browse;
pub(in crate::sources) mod channel;
pub(in crate::sources) mod history;
pub(in crate::sources) mod scan;
pub(in crate::sources) mod store;
pub(in crate::sources) mod workcopy;

pub(in crate::sources) struct Observation {
    pub(in crate::sources) head: Option<String>,
    pub(in crate::sources) scope: &'static str,
    pub(in crate::sources) reason: Option<&'static str>,
}

pub(in crate::sources) fn observe(policy: &super::model::SourcePolicy) -> Observation {
    match policy.kind.as_str() {
        "pijul" => match channel::head(policy) {
            Ok(head) => Observation {
                head: Some(head),
                scope: "current_channel_state",
                reason: None,
            },
            Err(reason) => Observation {
                head: None,
                scope: "current_channel_state",
                reason: Some(reason),
            },
        },
        _ => match store::open(policy).and_then(|repository| store::head(&repository)) {
            Ok(head) => Observation {
                head: Some(head.to_string()),
                scope: "revision",
                reason: None,
            },
            Err(reason) => Observation {
                head: None,
                scope: "revision",
                reason: Some(reason),
            },
        },
    }
}

pub(super) fn reject_symlink(path: &std::path::Path) -> Result<std::path::PathBuf, &'static str> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| "source path is unavailable")?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err("source path is not a plain directory");
    }
    Ok(path.to_owned())
}
