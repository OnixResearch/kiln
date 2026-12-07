//! Routing policy types, validation, and comment-command grammar.

use std::collections::{BTreeMap, BTreeSet};

use kiln_provider_api::PortResult;
use serde::{Deserialize, Serialize};

use crate::domain;
use crate::implementation::valid_label;

pub(super) const MAX_BODY_BYTES: usize = 1_048_576;
pub(super) const MAX_COMMENT_BODY_BYTES: usize = 262_144;
pub(super) const MAX_ACTOR_BYTES: usize = 128;
pub const MAX_ROUTING_ACTORS: usize = 256;
pub const MAX_ROUTING_RULES: usize = 128;
pub const MAX_ROUTING_PARAMS: usize = 16;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunbookRoutingMode {
    #[default]
    Dispatch,
    Fanout,
}

impl RunbookRoutingMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dispatch => "dispatch",
            Self::Fanout => "fanout",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingClaimPolicy {
    #[default]
    Refuse,
    Skip,
    Serialize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RoutingParamValue {
    Bool(bool),
    Integer(i64),
    Text(String),
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingFanoutOptions {
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub target_globs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_cap: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_policy: Option<RoutingClaimPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_path: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelRunbookRoute {
    pub label: String,
    pub runbook_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ref: Option<String>,
    #[serde(default)]
    pub params: BTreeMap<String, RoutingParamValue>,
    #[serde(default)]
    pub mode: RunbookRoutingMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fanout: Option<RoutingFanoutOptions>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRunbookRoute {
    pub command: String,
    pub runbook_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ref: Option<String>,
    #[serde(default)]
    pub params: BTreeMap<String, RoutingParamValue>,
    #[serde(default)]
    pub mode: RunbookRoutingMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fanout: Option<RoutingFanoutOptions>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookRoutingPolicy {
    pub allowed_actors: Vec<String>,
    #[serde(default = "default_true")]
    pub allow_issue_comments: bool,
    #[serde(default = "default_true")]
    pub allow_pull_request_comments: bool,
    #[serde(default = "default_true")]
    pub require_push_association: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_base_url: Option<String>,
    #[serde(default)]
    pub labels: Vec<LabelRunbookRoute>,
    #[serde(default)]
    pub commands: Vec<CommandRunbookRoute>,
}

impl RunbookRoutingPolicy {
    pub fn validate(&self) -> PortResult<()> {
        if !self.require_push_association {
            return Err(domain(
                "github_runbook_routing_policy",
                "policy.runbook_routing.require_push_association",
                "runbook routing must enforce push association checks",
            ));
        }
        if self.allowed_actors.is_empty() || self.allowed_actors.len() > MAX_ROUTING_ACTORS {
            return Err(domain(
                "github_runbook_routing_policy",
                "policy.runbook_routing.allowed_actors",
                "runbook routing allowed_actors must be non-empty and bounded",
            ));
        }
        let mut seen_actors = BTreeSet::new();
        for actor in &self.allowed_actors {
            if !valid_routing_actor_login(actor) || !seen_actors.insert(actor.as_str()) {
                return Err(domain(
                    "github_runbook_routing_policy",
                    "policy.runbook_routing.allowed_actors",
                    "runbook routing allowed_actors contains an invalid, wildcard, bot, or duplicate actor",
                ));
            }
        }
        if let Some(url) = &self.console_base_url {
            validate_console_base_url(url)?;
        }
        if self.labels.len() > MAX_ROUTING_RULES
            || self.commands.len() > MAX_ROUTING_RULES
            || (self.labels.is_empty() && self.commands.is_empty())
        {
            return Err(domain(
                "github_runbook_routing_policy",
                "policy.runbook_routing",
                "runbook routing must declare bounded label or command mappings",
            ));
        }
        let mut seen_labels = BTreeSet::new();
        for rule in &self.labels {
            if !valid_label(&rule.label) || !seen_labels.insert(rule.label.as_str()) {
                return Err(domain(
                    "github_runbook_routing_policy",
                    "policy.runbook_routing.labels",
                    "runbook routing label rule has an invalid or duplicate label",
                ));
            }
            validate_rule_common(
                &rule.runbook_id,
                rule.target.as_deref(),
                rule.target_ref.as_deref(),
                &rule.params,
                rule.mode,
                rule.fanout.as_ref(),
            )?;
        }
        let mut seen_commands = BTreeSet::new();
        for rule in &self.commands {
            if !valid_runbook_id(&rule.command) || !seen_commands.insert(rule.command.as_str()) {
                return Err(domain(
                    "github_runbook_routing_policy",
                    "policy.runbook_routing.commands",
                    "runbook routing command rule has an invalid or duplicate command",
                ));
            }
            validate_rule_common(
                &rule.runbook_id,
                rule.target.as_deref(),
                rule.target_ref.as_deref(),
                &rule.params,
                rule.mode,
                rule.fanout.as_ref(),
            )?;
        }
        Ok(())
    }

    #[must_use]
    pub fn allows_actor(&self, login: &str) -> bool {
        self.allowed_actors.iter().any(|actor| actor == login)
    }
}

fn validate_rule_common(
    runbook_id: &str,
    target: Option<&str>,
    target_ref: Option<&str>,
    params: &BTreeMap<String, RoutingParamValue>,
    mode: RunbookRoutingMode,
    fanout: Option<&RoutingFanoutOptions>,
) -> PortResult<()> {
    if !valid_runbook_id(runbook_id) {
        return Err(domain(
            "github_runbook_routing_policy",
            "policy.runbook_routing.runbook_id",
            "runbook routing rule declares an invalid runbook_id",
        ));
    }
    if target.is_some() && target_ref.is_some() {
        return Err(domain(
            "github_runbook_routing_policy",
            "policy.runbook_routing.target",
            "runbook routing rule cannot specify both target and target_ref",
        ));
    }
    if let Some(target) = target
        && !valid_target_spec(target)
    {
        return Err(domain(
            "github_runbook_routing_policy",
            "policy.runbook_routing.target",
            "runbook routing rule declares an invalid target",
        ));
    }
    if let Some(reference) = target_ref
        && !valid_target_ref(reference)
    {
        return Err(domain(
            "github_runbook_routing_policy",
            "policy.runbook_routing.target_ref",
            "runbook routing rule declares an invalid target_ref",
        ));
    }
    if params.len() > MAX_ROUTING_PARAMS {
        return Err(domain(
            "github_runbook_routing_policy",
            "policy.runbook_routing.params",
            "runbook routing rule exceeds parameter bound",
        ));
    }
    for (key, value) in params {
        if !valid_param_name(key) {
            return Err(domain(
                "github_runbook_routing_policy",
                "policy.runbook_routing.params",
                "runbook routing parameter name is invalid",
            ));
        }
        if let RoutingParamValue::Text(text) = value
            && (text.len() > 256 || text.chars().any(char::is_control))
        {
            return Err(domain(
                "github_runbook_routing_policy",
                "policy.runbook_routing.params",
                "runbook routing text parameter is invalid or exceeds 256 bytes",
            ));
        }
    }
    match mode {
        RunbookRoutingMode::Dispatch => {
            if fanout.is_some() || (target.is_none() && target_ref.is_none()) {
                return Err(domain(
                    "github_runbook_routing_policy",
                    "policy.runbook_routing.mode",
                    "dispatch rule requires target or target_ref and forbids fanout options",
                ));
            }
        }
        RunbookRoutingMode::Fanout => {
            let has_fanout_targets = fanout
                .is_some_and(|opts| !opts.targets.is_empty() || !opts.target_globs.is_empty());
            if target.is_none() && target_ref.is_none() && !has_fanout_targets {
                return Err(domain(
                    "github_runbook_routing_policy",
                    "policy.runbook_routing.fanout",
                    "fanout rule requires at least one target, target_ref, or target_glob",
                ));
            }
            if let Some(opts) = fanout {
                for t in &opts.targets {
                    if !valid_target_spec(t) {
                        return Err(domain(
                            "github_runbook_routing_policy",
                            "policy.runbook_routing.fanout.targets",
                            "fanout target is invalid",
                        ));
                    }
                }
                for glob in &opts.target_globs {
                    if glob.is_empty()
                        || glob.len() > 512
                        || glob.contains("..")
                        || glob.chars().any(|ch| ch.is_whitespace() || ch.is_control())
                    {
                        return Err(domain(
                            "github_runbook_routing_policy",
                            "policy.runbook_routing.fanout.target_globs",
                            "fanout target_glob is invalid",
                        ));
                    }
                }
                if opts.max_concurrency.is_some_and(|c| c == 0 || c > 32)
                    || opts.budget_cap.is_some_and(|b| b == 0 || b > 10_000)
                {
                    return Err(domain(
                        "github_runbook_routing_policy",
                        "policy.runbook_routing.fanout",
                        "fanout concurrency or budget_cap is outside bounds",
                    ));
                }
                if let Some(scope) = &opts.scope_path
                    && !valid_scope_path(scope)
                {
                    return Err(domain(
                        "github_runbook_routing_policy",
                        "policy.runbook_routing.fanout.scope_path",
                        "fanout scope_path is invalid",
                    ));
                }
            }
        }
    }
    Ok(())
}

pub fn valid_runbook_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

pub(crate) fn valid_routing_actor_login(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ACTOR_BYTES
        && !value.contains('*')
        && !value.to_ascii_lowercase().ends_with("[bot]")
        && !value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
}

fn valid_param_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
}

fn valid_target_ref(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 1024
        && !value.starts_with('-')
        && !value.contains("..")
        && !value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
}

pub(super) fn valid_target_spec(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 1280
        || value.contains("..")
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return false;
    }
    let Some((repo, reference)) = value.split_once('@') else {
        return false;
    };
    if reference.contains('@') || !valid_target_ref(reference) {
        return false;
    }
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    !owner.is_empty()
        && !name.is_empty()
        && !name.contains('/')
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn valid_scope_path(value: &str) -> bool {
    if value == "." {
        return true;
    }
    !value.is_empty()
        && value.len() <= 256
        && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
        && !value.contains('\\')
        && !value.starts_with('/')
        && !value.ends_with('/')
        && !value.contains("//")
        && !value.split('/').any(|seg| seg == "." || seg == "..")
}

pub fn validate_console_base_url(value: &str) -> PortResult<()> {
    let Some(rest) = value.strip_prefix("https://") else {
        return Err(domain(
            "github_runbook_routing_policy",
            "policy.runbook_routing.console_base_url",
            "console_base_url must use https://",
        ));
    };
    if value.len() > 512
        || value.ends_with('/')
        || rest.is_empty()
        || rest.starts_with('/')
        || rest.split('/').any(str::is_empty)
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
        || value.contains(['@', '?', '#'])
    {
        return Err(domain(
            "github_runbook_routing_policy",
            "policy.runbook_routing.console_base_url",
            "console_base_url is invalid",
        ));
    }
    Ok(())
}

/// Strictly parse an exact `/runbook <id>` command comment.
///
/// After `.trim()`, the entire comment body must equal `/runbook <id>`, with
/// ASCII space or tab separation only, a valid `RunbookId` (`^[a-z][a-z0-9-]{0,63}$`),
/// and zero trailing tokens, flags, targets, or extra lines.
#[must_use]
pub fn parse_runbook_comment_command(body: &str) -> Option<&str> {
    let trimmed = body.trim();
    let rest = trimmed.strip_prefix("/runbook")?;
    let first_sep = rest.bytes().next()?;
    if !matches!(first_sep, b' ' | b'\t') {
        return None;
    }
    let id = rest.trim_start_matches([' ', '\t']);
    if valid_runbook_id(id) { Some(id) } else { None }
}
