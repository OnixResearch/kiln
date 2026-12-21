//! Pure pointer-line planning and classification for `cairn agent workflow pointer`.
//!
//! No filesystem, environment, clock, process, or network access occurs here.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::agents_cli::AgentsCliPointerPolicy;
use super::evidence::{blake3_hex, canonical_json_hash};

pub const AGENTS_CLI_POINTER_SCHEMA_V1: &str = "cairn.agent-workflow-pointer.v1";
pub const POINTER_COMMAND_NAME: &str = "agent workflow pointer";
const MAX_TARGET_PATH_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerSelection {
    Candidate,
    Named,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PointerTargetState {
    Append,
    Current,
    Absent,
    Symlink,
    NonRegular,
    Oversize,
    NonUtf8,
    UnsafePath,
}

impl PointerTargetState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Append => "append",
            Self::Current => "current",
            Self::Absent => "absent",
            Self::Symlink => "symlink",
            Self::NonRegular => "non-regular",
            Self::Oversize => "oversize",
            Self::NonUtf8 => "non-utf8",
            Self::UnsafePath => "unsafe-path",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerObservedKind {
    Regular(String),
    Absent,
    Symlink,
    NonRegular,
    Oversize,
    NonUtf8,
    UnsafePath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerTargetObservation {
    pub path: String,
    pub selection: PointerSelection,
    pub observed: PointerObservedKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerTargetPlan {
    pub path: String,
    pub selection: PointerSelection,
    pub state: PointerTargetState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prior_blake3: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planned_blake3: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub appended_bytes: Option<usize>,
    #[serde(skip)]
    pub planned_content: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerPlan {
    pub schema: String,
    pub command: String,
    pub mode: String,
    pub mutated: bool,
    pub line: String,
    pub targets: Vec<PointerTargetPlan>,
    pub effects: usize,
    pub blockers: Vec<String>,
    pub plan_hash: String,
    pub policy_hash: String,
    pub non_claims: Vec<String>,
}

/// Validates a project-relative pointer target path before any read occurs.
#[must_use]
pub fn is_safe_pointer_target_path(path: &str) -> bool {
    if path.is_empty() || path.len() > MAX_TARGET_PATH_BYTES {
        return false;
    }
    if path.starts_with('/')
        || path.starts_with('\\')
        || path.starts_with('~')
        || path.contains('\0')
        || path.contains('\\')
        || path.contains('$')
        || path.contains('*')
        || path.contains('?')
        || path.contains('[')
        || path.contains(']')
    {
        return false;
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments
        .iter()
        .any(|segment| segment.is_empty() || *segment == "." || *segment == "..")
    {
        return false;
    }
    true
}

/// Normalizes and validates explicit `--target` paths against policy bounds.
pub fn validate_named_pointer_targets(
    targets: &[String],
    max_targets: usize,
) -> Result<Vec<String>, String> {
    if targets.len() > max_targets {
        return Err(format!(
            "pointer target count {} exceeds policy max_targets {max_targets}",
            targets.len()
        ));
    }
    let mut unique = BTreeSet::new();
    for target in targets {
        if !is_safe_pointer_target_path(target) {
            return Err(format!(
                "unsafe-path: pointer target {target:?} must be a safe project-relative path"
            ));
        }
        unique.insert(target.clone());
    }
    Ok(unique.into_iter().collect())
}

/// Computes planned file bytes when appending `line` to `prior`.
#[must_use]
pub fn planned_append_content(prior: &str, line: &str) -> (Vec<u8>, usize) {
    let mut out = Vec::with_capacity(prior.len() + line.len() + 2);
    out.extend_from_slice(prior.as_bytes());
    if !prior.is_empty() && !prior.ends_with('\n') {
        out.push(b'\n');
    }
    out.extend_from_slice(line.as_bytes());
    out.push(b'\n');
    let appended = out.len().saturating_sub(prior.len());
    (out, appended)
}

/// Purely classifies observed pointer targets and computes deterministic `plan_hash`.
pub fn build_pointer_plan(
    pointer_policy: &AgentsCliPointerPolicy,
    policy_hash: &str,
    non_claims: &[String],
    observations: &[PointerTargetObservation],
) -> PointerPlan {
    let mut sorted = observations.to_vec();
    sorted.sort_by(|left, right| left.path.cmp(&right.path));

    let mut targets = Vec::with_capacity(sorted.len());
    let mut effects = 0usize;
    let mut blockers = Vec::new();

    for observation in sorted {
        let selection = observation.selection;
        let path = observation.path;
        let plan = match observation.observed {
            PointerObservedKind::Regular(content) => {
                if content.len() > pointer_policy.max_target_bytes {
                    if selection == PointerSelection::Named {
                        blockers.push(format!("{path}: {}", PointerTargetState::Oversize.as_str()));
                    }
                    PointerTargetPlan {
                        path,
                        selection,
                        state: PointerTargetState::Oversize,
                        prior_blake3: None,
                        planned_blake3: None,
                        appended_bytes: None,
                        planned_content: None,
                    }
                } else if content
                    .lines()
                    .any(|line| line.contains(&pointer_policy.marker))
                {
                    let hash = blake3_hex(content.as_bytes());
                    PointerTargetPlan {
                        path,
                        selection,
                        state: PointerTargetState::Current,
                        prior_blake3: Some(hash.clone()),
                        planned_blake3: Some(hash),
                        appended_bytes: Some(0),
                        planned_content: None,
                    }
                } else {
                    let prior_hash = blake3_hex(content.as_bytes());
                    let (planned_bytes, appended) =
                        planned_append_content(&content, &pointer_policy.line);
                    let planned_hash = blake3_hex(&planned_bytes);
                    effects += 1;
                    PointerTargetPlan {
                        path,
                        selection,
                        state: PointerTargetState::Append,
                        prior_blake3: Some(prior_hash),
                        planned_blake3: Some(planned_hash),
                        appended_bytes: Some(appended),
                        planned_content: Some(planned_bytes),
                    }
                }
            }
            PointerObservedKind::Absent => {
                if selection == PointerSelection::Named {
                    blockers.push(format!("{path}: {}", PointerTargetState::Absent.as_str()));
                }
                PointerTargetPlan {
                    path,
                    selection,
                    state: PointerTargetState::Absent,
                    prior_blake3: None,
                    planned_blake3: None,
                    appended_bytes: None,
                    planned_content: None,
                }
            }
            PointerObservedKind::Symlink => {
                if selection == PointerSelection::Named {
                    blockers.push(format!("{path}: {}", PointerTargetState::Symlink.as_str()));
                }
                PointerTargetPlan {
                    path,
                    selection,
                    state: PointerTargetState::Symlink,
                    prior_blake3: None,
                    planned_blake3: None,
                    appended_bytes: None,
                    planned_content: None,
                }
            }
            PointerObservedKind::NonRegular => {
                if selection == PointerSelection::Named {
                    blockers.push(format!(
                        "{path}: {}",
                        PointerTargetState::NonRegular.as_str()
                    ));
                }
                PointerTargetPlan {
                    path,
                    selection,
                    state: PointerTargetState::NonRegular,
                    prior_blake3: None,
                    planned_blake3: None,
                    appended_bytes: None,
                    planned_content: None,
                }
            }
            PointerObservedKind::Oversize => {
                if selection == PointerSelection::Named {
                    blockers.push(format!("{path}: {}", PointerTargetState::Oversize.as_str()));
                }
                PointerTargetPlan {
                    path,
                    selection,
                    state: PointerTargetState::Oversize,
                    prior_blake3: None,
                    planned_blake3: None,
                    appended_bytes: None,
                    planned_content: None,
                }
            }
            PointerObservedKind::NonUtf8 => {
                if selection == PointerSelection::Named {
                    blockers.push(format!("{path}: {}", PointerTargetState::NonUtf8.as_str()));
                }
                PointerTargetPlan {
                    path,
                    selection,
                    state: PointerTargetState::NonUtf8,
                    prior_blake3: None,
                    planned_blake3: None,
                    appended_bytes: None,
                    planned_content: None,
                }
            }
            PointerObservedKind::UnsafePath => {
                blockers.push(format!(
                    "{path}: {}",
                    PointerTargetState::UnsafePath.as_str()
                ));
                PointerTargetPlan {
                    path,
                    selection,
                    state: PointerTargetState::UnsafePath,
                    prior_blake3: None,
                    planned_blake3: None,
                    appended_bytes: None,
                    planned_content: None,
                }
            }
        };
        targets.push(plan);
    }

    let plan_hash = compute_pointer_plan_hash(policy_hash, &pointer_policy.line, &targets);
    PointerPlan {
        schema: AGENTS_CLI_POINTER_SCHEMA_V1.to_string(),
        command: POINTER_COMMAND_NAME.to_string(),
        mode: "preview".to_string(),
        mutated: false,
        line: pointer_policy.line.clone(),
        targets,
        effects,
        blockers,
        plan_hash,
        policy_hash: policy_hash.to_string(),
        non_claims: non_claims.to_vec(),
    }
}

fn compute_pointer_plan_hash(
    policy_hash: &str,
    line: &str,
    targets: &[PointerTargetPlan],
) -> String {
    let value = serde_json::json!({
        "schema": AGENTS_CLI_POINTER_SCHEMA_V1,
        "policy_hash": policy_hash,
        "line": line,
        "targets": targets,
    });
    canonical_json_hash(&value)
}

/// Checks that a freshly re-observed pointer plan matches the reviewed `plan_hash`
/// and has zero blockers before any write occurs.
pub fn verify_pointer_recheck(
    expected_plan_hash: &str,
    current_plan: &PointerPlan,
) -> Result<(), String> {
    if !current_plan.blockers.is_empty() {
        return Err(format!(
            "pointer execution blocked: {}",
            current_plan.blockers.join(", ")
        ));
    }
    if current_plan.plan_hash != expected_plan_hash {
        return Err(format!(
            "pointer plan hash mismatch (target changed after preview): expected {expected_plan_hash}, observed {}",
            current_plan.plan_hash
        ));
    }
    Ok(())
}
