//! HTTP route dispatchers for all 83 extended MCP operations.

mod delivery;
mod panes;
mod placement;
mod queue;
mod system;

pub(super) enum FieldCheck {
    Str(&'static str),
    U64(&'static str),
    Bool(&'static str),
    Array(&'static str, &'static str),
}

pub(super) struct StaticRoute {
    name: &'static str,
    is_post: bool,
    path: &'static str,
    checks: &'static [FieldCheck],
}

impl StaticRoute {
    pub(super) const fn get(name: &'static str, path: &'static str) -> Self {
        Self {
            name,
            is_post: false,
            path,
            checks: &[],
        }
    }

    pub(super) const fn post(
        name: &'static str,
        path: &'static str,
        checks: &'static [FieldCheck],
    ) -> Self {
        Self {
            name,
            is_post: true,
            path,
            checks,
        }
    }
}

pub(super) fn check_fields(
    arguments: &serde_json::Value,
    name: &str,
    checks: &[FieldCheck],
) -> Result<(), String> {
    for check in checks {
        match *check {
            FieldCheck::Str(key) => super::check::require_str(arguments, name, key)?,
            FieldCheck::U64(key) => super::check::require_field(
                arguments,
                name,
                key,
                "an integer",
                super::check::opt_u64,
            )?,
            FieldCheck::Bool(key) => super::check::require_field(
                arguments,
                name,
                key,
                "a boolean",
                super::check::opt_bool,
            )?,
            FieldCheck::Array(key, label) => {
                super::check::require_array(arguments, name, key, label)?;
            }
        }
    }
    Ok(())
}

pub(super) fn dispatch_static(
    name: &str,
    arguments: &serde_json::Value,
    routes: &[StaticRoute],
) -> Result<Option<super::DispatchRoute>, String> {
    let Some(route) = routes.iter().find(|entry| entry.name == name) else {
        return Ok(None);
    };
    check_fields(arguments, name, route.checks)?;
    if route.is_post {
        json_post(route.path.to_owned(), arguments.clone())
    } else {
        json_get(route.path.to_owned())
    }
}

pub(super) struct IdPostSpec {
    pub(super) id_key: &'static str,
    pub(super) validate_id: fn(&str) -> Result<String, String>,
    pub(super) prefix: &'static str,
    pub(super) suffix: &'static str,
    pub(super) checks: &'static [FieldCheck],
}

pub(super) fn checked_id_post(
    name: &str,
    arguments: &serde_json::Value,
    spec: IdPostSpec,
) -> Result<Option<super::DispatchRoute>, String> {
    let id = (spec.validate_id)(super::check::req_str(arguments, name, spec.id_key)?)?;
    check_fields(arguments, name, spec.checks)?;
    json_post(
        format!("{}/{id}/{}", spec.prefix, spec.suffix),
        super::check::strip_keys(arguments, &[spec.id_key]),
    )
}

pub(super) fn json_get(path: String) -> Result<Option<super::DispatchRoute>, String> {
    Ok(Some(super::DispatchRoute::Json {
        method: "GET",
        path,
        body: None,
        claim_fence_update: None,
    }))
}

pub(super) type RouteHandler =
    fn(&str, &serde_json::Value) -> Result<Option<super::DispatchRoute>, String>;

pub(super) fn dispatch_first(
    name: &str,
    arguments: &serde_json::Value,
    handlers: &[RouteHandler],
) -> Result<Option<super::DispatchRoute>, String> {
    for handler in handlers {
        if let Some(route) = handler(name, arguments)? {
            return Ok(Some(route));
        }
    }
    Ok(None)
}

pub(super) fn json_post(
    path: String,
    body: serde_json::Value,
) -> Result<Option<super::DispatchRoute>, String> {
    Ok(Some(super::DispatchRoute::Json {
        method: "POST",
        path,
        body: Some(body),
        claim_fence_update: None,
    }))
}

/// Dispatch one of the 83 extended MCP operations to a [`super::DispatchRoute`].
///
/// Returns `Ok(None)` when `name` is not handled here (handled by core 34 operations
/// in `host`), `Ok(Some(route))` when validated, or `Err(msg)` for invalid
/// arguments before any HTTP call.
pub(super) fn dispatch(
    name: &str,
    arguments: &serde_json::Value,
    resolve_fence: super::ClaimFenceResolver<'_>,
) -> Result<Option<super::DispatchRoute>, String> {
    if let Some(route) = system::handle(name, arguments, resolve_fence)? {
        return Ok(Some(route));
    }
    if let Some(route) = dispatch_first(name, arguments, queue::HANDLERS)? {
        return Ok(Some(route));
    }
    if let Some(route) = placement::handle(name, arguments)? {
        return Ok(Some(route));
    }
    if let Some(route) = delivery::handle(name, arguments)? {
        return Ok(Some(route));
    }
    dispatch_first(name, arguments, panes::HANDLERS)
}
