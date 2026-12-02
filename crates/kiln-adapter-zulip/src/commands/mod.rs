//! Pure interactive Zulip operator command parser, fail-closed authorizer,
//! Kiln Fleet API request planner, and bounded Markdown reply formatter.
//!
//! Recognizes `/kiln ...` and `@kiln ...` (including Zulip's native `@**kiln**`
//! / `@_**kiln**` mention syntax), enforces read vs. admin-write allowlists,
//! suppresses the bot's own messages to prevent loops, and maps commands to
//! exact Kiln Fleet `/v1/*` requests tagged with `actor = "zulip:<sender>"`.

mod clauses;
mod model;
mod render;
mod requests;
mod syntax;
#[cfg(test)]
mod tests;

pub use model::{
    CommandPrivilege, CommandReaction, CommandRouteDecision, MAX_COMMAND_ARG_BYTES, MAX_TABLE_ROWS,
    OperatorCommand, PlannedFleetAction,
};
pub use render::format_command_reply;
pub use requests::{concise_help_markdown, plan_fleet_action};
pub use syntax::{
    parse_operator_command, route_inbound_message, route_operator_message, strip_command_trigger,
    zulip_actor,
};
