//! Authenticated campaign controls over the canonical campaign owner.
//!
//! Start previews and the decision inbox are read-only. Commands are typed
//! intents that the canonical owner applies with its durable command record.
//! This shell authorizes them against a control profile that it rereads for
//! every request, so a removed or expired grant stops working at once.

mod cfg;
mod codec;
mod commands;
mod queue;
mod specs;
#[cfg(test)]
mod tests;

pub const PROFILE_SCHEMA: &str = "kiln.web-campaign-controls.v1";
pub const DEFINITIONS_SCHEMA: &str = "kiln.campaign-definitions.v1";
pub const INBOX_SCHEMA: &str = "kiln.campaign-inbox.v1";
pub const RESULT_SCHEMA: &str = "kiln.campaign-command-result.v1";
pub const DEFINITIONS_ROUTE: &str = "/api/implementation/campaign-definitions";
pub const INBOX_ROUTE: &str = "/api/implementation/campaigns/inbox";
pub const COMMANDS_ROUTE: &str = "/api/implementation/campaigns/commands";
pub const ROUTES: [&str; 3] = [DEFINITIONS_ROUTE, INBOX_ROUTE, COMMANDS_ROUTE];

const MAX_RESPONSE_BYTES: usize = 4 * 1_048_576;
const NON_CLAIMS: [&str; 4] = [
    "a preview, inbox or command result grants no claim, dispatch, delivery or completion",
    "pause stops successor admission and decision issuance; running attempts and workers are not stopped",
    "cancellation does not observe worker termination, provider cleanup or refunded usage",
    "profile grants are listed principals, not holder-bound capabilities",
];

/// One authenticated control request.
#[derive(Clone, Copy, Debug)]
pub struct ControlRequest<'a> {
    pub method: &'a str,
    pub target: &'a str,
    pub body: &'a [u8],
    pub principal: &'a str,
    pub role: crate::engine::Role,
    pub now_ms: u64,
}

/// A response plus the denial code a server records in its audit.
#[derive(Clone, Debug)]
pub struct ControlResponse {
    pub response: crate::engine::ApiResponse,
    pub denial: Option<&'static str>,
}

/// Service-side controls. Nothing here outlives one request but two paths.
#[derive(Clone, Debug)]
pub struct Controls {
    profile: std::path::PathBuf,
    observation: std::path::PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Route {
    Definitions,
    Inbox,
    Commands,
}

impl Controls {
    /// Admit the profile and its definitions at startup. `observation` is the
    /// `--implementation-work` database the console displays; the controls
    /// must name the same file.
    pub fn new(
        profile: &std::path::Path,
        observation: Option<&std::path::Path>,
    ) -> Result<Self, String> {
        let observation = observation.ok_or("campaign controls require --implementation-work")?;
        let loaded = cfg::Profile::load(profile).map_err(str::to_owned)?;
        cfg::same_database(&loaded.campaign_database, observation)?;
        cfg::read_definitions(&loaded).map_err(str::to_owned)?;
        Ok(Self {
            profile: profile.to_owned(),
            observation: observation.to_owned(),
        })
    }

    fn current_profile(&self) -> Result<cfg::Profile, ()> {
        let loaded = cfg::Profile::load(&self.profile).map_err(|_| ())?;
        cfg::same_database(&loaded.campaign_database, &self.observation).map_err(|_| ())?;
        Ok(loaded)
    }

    // r[impl kiln.implementation.campaign.controls.scenario.roles]
    pub fn response(&self, request: &ControlRequest<'_>) -> ControlResponse {
        if request.role == crate::engine::Role::Worker {
            return denied("campaign_controls_forbidden");
        }
        let (path, query) = request
            .target
            .split_once('?')
            .map_or((request.target, None), |(path, query)| (path, Some(query)));
        let route = match path {
            DEFINITIONS_ROUTE => Route::Definitions,
            INBOX_ROUTE => Route::Inbox,
            COMMANDS_ROUTE => Route::Commands,
            _ => return failure(404, "route_missing"),
        };
        let method = if route == Route::Commands {
            "POST"
        } else {
            "GET"
        };
        if request.method != method {
            return failure(405, "campaign_controls_method_denied");
        }
        if route != Route::Commands && !request.body.is_empty() {
            return failure(400, "unexpected_body");
        }
        if route != Route::Inbox && query.is_some() {
            return failure(400, "campaign_controls_query_invalid");
        }
        if route == Route::Commands && request.role != crate::engine::Role::Operator {
            return denied("campaign_command_denied");
        }
        let Ok(loaded) = self.current_profile() else {
            return failure(503, "campaign_controls_unavailable");
        };
        match route {
            Route::Definitions => specs::definitions(&loaded, request),
            Route::Inbox => match query.map(inbox_campaign) {
                Some(Ok(campaign_id)) => queue::inbox(&loaded, request, &campaign_id),
                _ => failure(400, "campaign_controls_query_invalid"),
            },
            Route::Commands => commands::command(&loaded, request),
        }
    }
}

fn inbox_campaign(query: &str) -> Result<String, ()> {
    let value = query
        .strip_prefix("campaign=")
        .filter(|value| {
            value.len() <= kiln_core::implementation::campaign::MAX_ID_BYTES * 3
                && !value.contains('&')
        })
        .ok_or(())?;
    let identity = crate::engine::api::decoded(value)?;
    if !cfg::valid_campaign_id(&identity) {
        return Err(());
    }
    Ok(identity)
}

pub(super) fn respond(status: u16, body: &impl serde::Serialize) -> ControlResponse {
    match serde_json::to_vec(body) {
        Ok(body) if body.len() <= MAX_RESPONSE_BYTES => ControlResponse {
            response: crate::engine::ApiResponse {
                status,
                content_type: "application/json",
                body,
                download_name: None,
                headers: Vec::new(),
            },
            denial: None,
        },
        _ => failure(503, "campaign_controls_byte_bound"),
    }
}

fn message(code: &str) -> &'static str {
    match code {
        "campaign_version_conflict"
        | "campaign_definition_changed"
        | "campaign_decision_stale"
        | "campaign_decision_scope_changed" => {
            "Campaign state changed since it was displayed; reload and review."
        }
        "campaign_request_conflict" => "This request ID was already used for another command.",
        "campaign_command_denied" | "campaign_controls_forbidden" => {
            "No current grant admits this command for this principal."
        }
        "campaign_endpoint_unsupported" => {
            "A member's completion goal is not offered by the definition's delivery route."
        }
        "campaign_exists" => {
            "The campaign already exists; a changed selection needs an explicit owner revision."
        }
        "campaign_admission_closed" => "Campaign admission is paused or cancelled.",
        "campaign_decision_queue_full" => "The shared outstanding decision bound is full.",
        "campaign_decision_unknown" => "The decision is not retained by this campaign.",
        "campaign_not_found" => "The campaign is not in the canonical store.",
        _ => "Request could not be admitted",
    }
}

pub(super) fn failure(status: u16, code: &'static str) -> ControlResponse {
    ControlResponse {
        response: crate::engine::ApiResponse {
            status,
            content_type: "application/json",
            body: serde_json::json!({"code": code, "message": message(code)})
                .to_string()
                .into_bytes(),
            download_name: None,
            headers: Vec::new(),
        },
        denial: None,
    }
}

pub(super) fn denied(code: &'static str) -> ControlResponse {
    ControlResponse {
        denial: Some(code),
        ..failure(403, code)
    }
}
