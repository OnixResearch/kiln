//! Shared HTTP/API response, path validation, identity, and service-config
//! traits consumed by `kiln-review-service`, `kiln-cairn-service`, and `kiln-web-service`.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use kiln_ci_core::monorepo::AdmittedScope;
use kiln_codec::encode_and_identify;
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const MAX_PROFILE_BYTES: usize = 1_048_576;
pub const MAX_AGENT_TEXT_BYTES: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Viewer,
    Operator,
    Worker,
}

#[derive(Clone, Debug)]
pub struct ApiResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    pub download_name: Option<String>,
    pub headers: Vec<(&'static str, String)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewBuildEvidence {
    pub source_run_id: String,
    pub request_id: String,
    pub profile_identity: ContentId,
    pub node_id: kiln_types::Alias,
    pub plan: kiln_ci_core::build::BuildEffectPlan,
    pub product_paths: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<kiln_ci_core::build::BuildEvaluationObservation>,
}

pub fn identity<T: Serialize>(value: &T) -> Result<ContentId, String> {
    encode_and_identify(value, MAX_PROFILE_BYTES)
        .map(|(_, id)| id)
        .map_err(|_| "canonical identity exceeds its bound".into())
}

pub fn json_response(status: u16, value: impl Serialize) -> Result<ApiResponse, String> {
    Ok(ApiResponse {
        status,
        content_type: "application/json",
        body: serde_json::to_vec(&value).map_err(|_| "response encoding failed")?,
        download_name: None,
        headers: Vec::new(),
    })
}

pub fn error(status: u16, code: &str) -> Result<ApiResponse, String> {
    json_response(
        status,
        json!({"code":code,"message":match status {400=>"Request does not match the bounded API contract",403=>"Role is not authorized for this operation",404=>"Requested resource was not found",409=>"Request conflicts with current identity or retained state",_=>"Provider operation is unavailable or ambiguous"}}),
    )
}

#[allow(clippy::result_unit_err)]
pub fn query(target: &str) -> Result<(&str, BTreeMap<&str, &str>), ()> {
    if target.len() > 8192 || target.bytes().any(|b| b.is_ascii_control()) {
        return Err(());
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut values = BTreeMap::new();
    if !query.is_empty() {
        for item in query.split('&') {
            let (k, v) = item.split_once('=').ok_or(())?;
            if values.insert(k, v).is_some() {
                return Err(());
            }
        }
    }
    Ok((path, values))
}

#[allow(clippy::result_unit_err)]
pub fn decoded(value: &str) -> Result<String, ()> {
    let mut bytes = Vec::new();
    let mut chars = value.bytes();
    while let Some(b) = chars.next() {
        if b == b'%' {
            let a = chars.next().ok_or(())?;
            let c = chars.next().ok_or(())?;
            let digit = |v: u8| (v as char).to_digit(16).map(|d| d as u8).ok_or(());
            bytes.push(digit(a)? * 16 + digit(c)?);
        } else if b == b'+' {
            bytes.push(b' ');
        } else {
            bytes.push(b);
        }
    }
    String::from_utf8(bytes).map_err(|_| ())
}

pub fn absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
}

pub fn identifier(value: &str) -> bool {
    kiln_types::is_valid_safe_id(value, 128)
}

/// Lexically canonical repository path text shared by every project on one
/// repository. `absolute` already rejects `.`/`..`, so components suffice.
pub fn canonical_repository(path: &Path) -> String {
    let mut text = String::new();
    for part in path.components() {
        if let Component::Normal(part) = part {
            text.push('/');
            text.push_str(&part.to_string_lossy());
        }
    }
    if text.is_empty() {
        text.push('/');
    }
    text
}

/// Read-only view of one admitted CI project consumed by `code_review` and `monorepo`.
pub trait ReviewProjectView {
    fn project_id(&self) -> &str;
    fn project_label(&self) -> &str;
    fn repository_path(&self) -> &Path;
    fn reference(&self) -> &str;
    fn admitted_references(&self) -> &[String];
    fn repository_key(&self) -> String;
    fn has_scope(&self) -> bool;
    fn admitted_scope(&self) -> Result<Option<AdmittedScope>, String>;
    fn untrusted_capable(&self) -> bool;
}

/// Read-only view of a service profile consumed by `code_review`.
pub trait ReviewServiceView {
    type Project: ReviewProjectView;
    fn projects(&self) -> &[Self::Project];
}

/// Materialized project projection retained inside `code_review::Workspace`
/// so `Workspace` remains independent of `kiln-web-service::profile`.
#[derive(Clone, Debug)]
pub struct ReviewProjectInfo {
    pub id: String,
    pub label: String,
    pub repository_path: PathBuf,
    pub reference: String,
    pub admitted_references: Vec<String>,
    pub repository_key: String,
    pub has_scope: bool,
    pub admitted_scope: Option<AdmittedScope>,
    pub untrusted_capable: bool,
}

impl ReviewProjectInfo {
    pub fn from_view<P: ReviewProjectView>(project: &P) -> Result<Self, String> {
        Ok(Self {
            id: project.project_id().to_owned(),
            label: project.project_label().to_owned(),
            repository_path: project.repository_path().to_path_buf(),
            reference: project.reference().to_owned(),
            admitted_references: project.admitted_references().to_vec(),
            repository_key: project.repository_key(),
            has_scope: project.has_scope(),
            admitted_scope: project.admitted_scope()?,
            untrusted_capable: project.untrusted_capable(),
        })
    }
}

impl ReviewProjectView for ReviewProjectInfo {
    fn project_id(&self) -> &str {
        &self.id
    }
    fn project_label(&self) -> &str {
        &self.label
    }
    fn repository_path(&self) -> &Path {
        &self.repository_path
    }
    fn reference(&self) -> &str {
        &self.reference
    }
    fn admitted_references(&self) -> &[String] {
        &self.admitted_references
    }
    fn repository_key(&self) -> String {
        self.repository_key.clone()
    }
    fn has_scope(&self) -> bool {
        self.has_scope
    }
    fn admitted_scope(&self) -> Result<Option<AdmittedScope>, String> {
        Ok(self.admitted_scope.clone())
    }
    fn untrusted_capable(&self) -> bool {
        self.untrusted_capable
    }
}

/// Open or create a `0o600` private regular file with `O_NOFOLLOW | O_NONBLOCK | extra_flags`,
/// verifying single-link regular-file ownership by the current effective UID and exact `0o600` mode.
pub fn open_private_owned_file(
    path: &Path,
    extra_flags: i32,
    open_err: &'static str,
    meta_err: &'static str,
    owner_err: &'static str,
) -> Result<std::fs::File, String> {
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | extra_flags)
        .open(path)
        .map_err(|_| open_err)?;
    let metadata = file.metadata().map_err(|_| meta_err)?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != nix::unistd::geteuid().as_raw()
        || metadata.mode() & 0o777 != 0o600
    {
        return Err(owner_err.into());
    }
    Ok(file)
}
