//! Bidirectional conformance tests for `FLEET_RPC_REGISTRY` across all five
//! control-plane surfaces:
//! 1. `kiln_impl_core::authority::ENTRY_POINTS` (`FLEET_API`)
//! 2. `crates/kiln-fleet/src/api.rs` (`Service::route` arms + `match_rpc_endpoint`)
//! 3. `crates/kiln-fleet/src/mcp.rs` (live MCP `tools/list` catalog)
//! 4. `crates/kiln-fleet/src/cli.rs` (`USAGE` subcommand documentation)
//! 5. `crates/kiln-web-service/src/fleet.rs` + `guest_move.rs` (`upstream_path` allowlist)
//!
//! Includes negative drift-rejection tests covering unregistered synthetic
//! routes, denied proxy leaks, missing surfaces, and mismatched `AccessTier`.

use std::collections::{BTreeMap, BTreeSet};

use kiln_fleet::api::{lookup_rpc_route, match_rpc_endpoint};
use kiln_fleet::cli::USAGE;
use kiln_fleet::client::ApiClient;
use kiln_fleet::mcp::McpServer;
use kiln_fleet_core::routes::{FleetRpcId, IdParamKind};
use kiln_fleet_core::rpc_registry::{
    AccessTier, FLEET_RPC_REGISTRY, FleetRpcSpec, HttpMethod, WebProxyPolicy,
    is_web_proxy_admitted, lookup_mcp_tool, lookup_rpc, validate_rpc_registry,
};
use kiln_impl_core::authority::{ENTRY_POINTS, EntryClass, FLEET_API};
use serde_json::Value;

const API_SOURCE: &str = include_str!("../src/api.rs");
const WEB_FLEET_SOURCE: &str = include_str!("../../kiln-web-service/src/fleet.rs");
const WEB_GUEST_MOVE_SOURCE: &str = include_str!("../../kiln-web-service/src/guest_move.rs");

type TestResult = Result<(), String>;
type NormalizedRoute = (String, String);

fn normalize_template_path(template: &str) -> String {
    let Some(rest) = template.strip_prefix("/v1/") else {
        return template.to_owned();
    };
    let parts: Vec<&str> = rest
        .split('/')
        .map(|segment| {
            if segment.starts_with('{') && segment.ends_with('}') && segment.len() > 2 {
                "{param}"
            } else {
                segment
            }
        })
        .collect();
    format!("/v1/{}", parts.join("/"))
}

fn concrete_sample_path(template: &str) -> String {
    let sample_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let Some(rest) = template.strip_prefix("/v1/") else {
        return template.to_owned();
    };
    let parts: Vec<&str> = rest
        .split('/')
        .map(|segment| match segment {
            "{name}" => "aspen3",
            "{pane}" => "w1:p1",
            "{id}" => sample_hex,
            other if other.starts_with('{') && other.ends_with('}') => "sample",
            other => other,
        })
        .collect();
    format!("/v1/{}", parts.join("/"))
}

fn access_matches_entry_class(spec: &FleetRpcSpec, class: EntryClass) -> bool {
    matches!(
        (spec.access, class),
        (AccessTier::PublicRead, EntryClass::ObservationOnly)
            | (
                AccessTier::PeerWrite | AccessTier::OperatorWrite,
                EntryClass::Protected(_) | EntryClass::Reconcile(_) | EntryClass::OperatorConfig,
            )
    ) || (spec.access == AccessTier::OperatorWrite
        && class == EntryClass::ObservationOnly
        && spec.path.starts_with("/v1/placement/"))
}

/// Split a top-level comma-separated slice pattern `[a, b, c]` while respecting
/// quotes and parentheses.
fn split_top_level(input: &str, delimiter: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;

    for ch in input.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                current.push(ch);
            }
            '(' if !in_quotes => {
                paren_depth = paren_depth.saturating_add(1);
                current.push(ch);
            }
            ')' if !in_quotes => {
                paren_depth = paren_depth.saturating_sub(1);
                current.push(ch);
            }
            '[' if !in_quotes => {
                bracket_depth = bracket_depth.saturating_add(1);
                current.push(ch);
            }
            ']' if !in_quotes => {
                bracket_depth = bracket_depth.saturating_sub(1);
                current.push(ch);
            }
            c if c == delimiter && !in_quotes && paren_depth == 0 && bracket_depth == 0 => {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_owned());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        parts.push(trimmed.to_owned());
    }
    parts
}

fn extract_quoted_alternatives(pattern: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in pattern.chars() {
        if ch == '"' {
            if in_quotes {
                out.push(current.clone());
                current.clear();
            }
            in_quotes = !in_quotes;
        } else if in_quotes {
            current.push(ch);
        }
    }
    out
}

/// Expand one `(method_pat, [seg1, seg2, ...])` match pattern into all
/// normalized `(METHOD, /v1/...)` pairs it covers.
fn expand_route_pattern(
    method_pat: &str,
    slice_body: &str,
) -> Result<Vec<NormalizedRoute>, String> {
    let methods = extract_quoted_alternatives(method_pat);
    if methods.is_empty() {
        return Ok(Vec::new());
    }
    let raw_segments = split_top_level(slice_body, ',');
    if raw_segments.iter().any(|segment| segment == "..") {
        // Delegation wildcard arm (e.g. guest-move delegation to guest_move.rs).
        return Ok(Vec::new());
    }
    let mut segment_choices: Vec<Vec<String>> = Vec::with_capacity(raw_segments.len());
    for seg in raw_segments {
        let quoted = extract_quoted_alternatives(&seg);
        if !quoted.is_empty() {
            segment_choices.push(quoted);
        } else if seg
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            segment_choices.push(vec!["{param}".to_owned()]);
        } else {
            return Err(format!("unrecognized route segment pattern `{seg}`"));
        }
    }

    let mut paths = vec![String::from("/v1")];
    for choices in segment_choices {
        let mut next_paths = Vec::with_capacity(paths.len().saturating_mul(choices.len()));
        for prefix in &paths {
            for choice in &choices {
                next_paths.push(format!("{prefix}/{choice}"));
            }
        }
        paths = next_paths;
    }

    let mut routes = Vec::with_capacity(methods.len().saturating_mul(paths.len()));
    for method in methods {
        for path in &paths {
            routes.push((method.clone(), path.clone()));
        }
    }
    Ok(routes)
}

/// Parse all `(method, [segments...])` arms from a Rust `match (method, segments.as_slice())`
/// block delimited by `start_marker` and `stop_marker`.
fn extract_match_arms(
    source: &str,
    start_marker: &str,
    stop_marker: &str,
) -> Result<BTreeSet<NormalizedRoute>, String> {
    let start = source
        .find(start_marker)
        .ok_or_else(|| format!("missing start marker `{start_marker}`"))?;
    let after_start = source
        .get(start..)
        .ok_or_else(|| "slice out of bounds after start marker".to_owned())?;
    let end = after_start
        .find(stop_marker)
        .ok_or_else(|| format!("missing stop marker `{stop_marker}`"))?;
    let block = after_start
        .get(..end)
        .ok_or_else(|| "slice out of bounds before stop marker".to_owned())?;

    // Strip line comments so `// ...` annotations never confuse parenthesis scanning.
    let mut cleaned = String::with_capacity(block.len());
    for line in block.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            continue;
        }
        cleaned.push_str(line);
        cleaned.push('\n');
    }

    let open_brace = cleaned
        .find('{')
        .ok_or_else(|| "missing opening brace for route match".to_owned())?;
    let body = cleaned
        .get(open_brace.saturating_add(1)..)
        .ok_or_else(|| "missing match body".to_owned())?;

    let mut routes = BTreeSet::new();
    let chars: Vec<char> = body.chars().collect();
    let mut idx: usize = 0;
    let mut brace_depth: usize = 0;
    let mut in_quotes = false;

    while let Some(&ch) = chars.get(idx) {
        if ch == '"' {
            in_quotes = !in_quotes;
            idx = idx.saturating_add(1);
            continue;
        }
        if !in_quotes {
            match ch {
                '{' => brace_depth = brace_depth.saturating_add(1),
                '}' => brace_depth = brace_depth.saturating_sub(1),
                '(' if brace_depth == 0 => {
                    // Capture top-level tuple `(method, [...])` up to its matching `)`.
                    let start_idx = idx.saturating_add(1);
                    let mut depth: usize = 1;
                    let mut tuple_quotes = false;
                    let mut scan = start_idx;
                    while let Some(&inner) = chars.get(scan) {
                        if inner == '"' {
                            tuple_quotes = !tuple_quotes;
                        } else if !tuple_quotes {
                            if inner == '(' {
                                depth = depth.saturating_add(1);
                            } else if inner == ')' {
                                depth = depth.saturating_sub(1);
                                if depth == 0 {
                                    break;
                                }
                            }
                        }
                        scan = scan.saturating_add(1);
                    }
                    if depth == 0
                        && let Some(tuple_slice) = chars.get(start_idx..scan)
                    {
                        let tuple_str: String = tuple_slice.iter().collect();
                        let tuple_parts = split_top_level(&tuple_str, ',');
                        if let (Some(method_pat), Some(slice_pat)) =
                            (tuple_parts.first(), tuple_parts.get(1))
                            && let Some(inner_slice) = slice_pat
                                .trim()
                                .strip_prefix('[')
                                .and_then(|s| s.strip_suffix(']'))
                        {
                            // Verify this tuple precedes `=>` (possibly after an `if` guard)
                            // so function call tuples inside arm bodies are ignored.
                            let rest_after: String = chars
                                .get(scan.saturating_add(1)..)
                                .map_or_else(String::new, |tail| tail.iter().take(160).collect());
                            let looks_like_arm = rest_after
                                .split('{')
                                .next()
                                .is_some_and(|prefix| prefix.contains("=>"));
                            if looks_like_arm {
                                for route in expand_route_pattern(method_pat, inner_slice)? {
                                    routes.insert(route);
                                }
                            }
                        }
                        idx = scan.saturating_add(1);
                        continue;
                    }
                }
                _ => {}
            }
        }
        idx = idx.saturating_add(1);
    }

    Ok(routes)
}

fn extract_api_routes() -> Result<BTreeSet<NormalizedRoute>, String> {
    extract_match_arms(
        API_SOURCE,
        "let outcome = match (method, segments.as_slice()) {",
        "\"fleet_method\"",
    )
}

fn extract_web_proxy_id_specs() -> Result<BTreeSet<String>, String> {
    if !WEB_FLEET_SOURCE.contains("FleetRpcId::from_spec_id(spec.id)")
        || !WEB_FLEET_SOURCE.contains("route.validate_path_params(concrete_path)")
        || !WEB_FLEET_SOURCE.contains("match route.query_kind()")
    {
        return Err(
            "kiln-web-service/src/fleet.rs must delegate path-param and query validation exhaustively to FleetRpcId"
                .to_owned(),
        );
    }

    let mut ids = BTreeSet::new();
    for &route in &FleetRpcId::ALL {
        let spec = route.spec();
        if spec.web_proxy == WebProxyPolicy::Parameterized
            && route.id_param_kind() != IdParamKind::None
        {
            ids.insert(spec.id.to_owned());
        }
    }
    Ok(ids)
}

fn extract_guest_move_proxy_routes() -> Result<BTreeSet<NormalizedRoute>, String> {
    extract_match_arms(
        WEB_GUEST_MOVE_SOURCE,
        "match (method, segments.as_slice()) {",
        "_ => None,",
    )
}

fn extract_live_mcp_tools() -> Result<BTreeSet<String>, String> {
    let client = ApiClient::new("http://127.0.0.1:1")?;
    let mut server = McpServer::new(client, None);
    let reply = server
        .handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
        .ok_or_else(|| "MCP tools/list returned no reply".to_owned())?;
    let parsed: Value =
        serde_json::from_str(&reply).map_err(|err| format!("invalid tools/list JSON: {err}"))?;
    let tools = parsed
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing /result/tools array".to_owned())?;
    let mut names = BTreeSet::new();
    for tool in tools {
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "tool entry missing string name".to_owned())?;
        if !names.insert(name.to_owned()) {
            return Err(format!("duplicate MCP tool `{name}` in tools/list"));
        }
    }
    Ok(names)
}

fn cli_usage_documents_command(usage: &str, command: &str) -> bool {
    if let Some(swarm_sub) = command.strip_prefix("swarm ") {
        return usage.lines().any(|line| {
            let trimmed = line.trim();
            trimmed.starts_with("kiln-fleet swarm ")
                && trimmed
                    .split(|ch: char| ch.is_whitespace() || ch == '|')
                    .any(|token| token == swarm_sub)
        });
    }
    usage.lines().any(|line| {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("kiln-fleet ") else {
            return false;
        };
        if rest.contains(" | ") && !rest.starts_with("swarm ") {
            rest.split('|').any(|part| part.trim() == command)
        } else {
            rest.split_whitespace().next() == Some(command)
        }
    })
}

fn check_authority_parity(
    specs: &[FleetRpcSpec],
    entry_points: &BTreeMap<String, EntryClass>,
) -> Result<(), String> {
    let mut seen_routes = BTreeSet::new();
    for spec in specs {
        let expected_route = format!("{} {}", spec.method.as_str(), spec.path);
        if spec.authority_route != expected_route {
            return Err(format!(
                "spec `{}` authority_route `{}` != `{expected_route}`",
                spec.id, spec.authority_route
            ));
        }
        seen_routes.insert(spec.authority_route.to_owned());
        let Some(&class) = entry_points.get(spec.authority_route) else {
            return Err(format!(
                "registered RPC `{}` missing from authority ENTRY_POINTS",
                spec.authority_route
            ));
        };
        if !access_matches_entry_class(spec, class) {
            return Err(format!(
                "access tier mismatch for `{}`: registry={:?}, authority={class:?}",
                spec.authority_route, spec.access
            ));
        }
    }
    for route in entry_points.keys() {
        if !seen_routes.contains(route) {
            return Err(format!(
                "authority ENTRY_POINTS route `{route}` is unregistered in FLEET_RPC_REGISTRY"
            ));
        }
    }
    Ok(())
}

fn check_api_route_parity(
    specs: &[FleetRpcSpec],
    api_routes: &BTreeSet<NormalizedRoute>,
) -> Result<(), String> {
    let mut registry_routes = BTreeSet::new();
    for spec in specs {
        let normalized = (
            spec.method.as_str().to_owned(),
            normalize_template_path(spec.path),
        );
        if !api_routes.contains(&normalized) {
            return Err(format!(
                "registered RPC `{} {}` missing from kiln-fleet api.rs Service::route",
                spec.method.as_str(),
                spec.path
            ));
        }
        registry_routes.insert(normalized);
    }
    for (method, path) in api_routes {
        if !registry_routes.contains(&(method.clone(), path.clone())) {
            return Err(format!(
                "unregistered Service::route arm `{method} {path}` not present in FLEET_RPC_REGISTRY"
            ));
        }
    }
    Ok(())
}

fn check_mcp_tool_parity(
    specs: &[FleetRpcSpec],
    mcp_tools: &BTreeSet<String>,
) -> Result<(), String> {
    let mut registered_tools = BTreeSet::new();
    for spec in specs {
        if let Some(tool) = spec.mcp_tool {
            if !mcp_tools.contains(tool) {
                return Err(format!(
                    "registered MCP tool `{tool}` (rpc `{}`) missing from mcp.rs tools/list",
                    spec.id
                ));
            }
            registered_tools.insert(tool.to_owned());
        }
    }
    for tool in mcp_tools {
        if !registered_tools.contains(tool) {
            return Err(format!(
                "unregistered MCP tool `{tool}` in mcp.rs tools/list missing from FLEET_RPC_REGISTRY"
            ));
        }
    }
    Ok(())
}

fn check_cli_usage_parity(specs: &[FleetRpcSpec], usage: &str) -> Result<(), String> {
    for spec in specs {
        if let Some(command) = spec.cli_command
            && !cli_usage_documents_command(usage, command)
        {
            return Err(format!(
                "registered CLI command `{command}` (rpc `{}`) missing from cli::USAGE",
                spec.id
            ));
        }
    }
    Ok(())
}

fn check_web_proxy_parity(
    specs: &[FleetRpcSpec],
    web_source: &str,
    id_param_specs: &BTreeSet<String>,
    guest_move_routes: &BTreeSet<NormalizedRoute>,
) -> Result<(), String> {
    // 1. Verify kiln-web-service/src/fleet.rs delegates directly to FLEET_RPC_REGISTRY
    //    and rejects WebProxyPolicy::Denied.
    if !web_source.contains("lookup_rpc(http_method, &v1_path)")
        || !web_source.contains("WebProxyPolicy::Denied => return None")
    {
        return Err(
            "kiln-web-service/src/fleet.rs upstream_path must delegate to lookup_rpc and deny WebProxyPolicy::Denied"
                .to_owned(),
        );
    }

    // 2. Verify bidirectional parity for every parameterized `{id}` spec handled by
    //    validate_rpc_path_params, and verify every parameterized segment name is supported.
    let mut expected_id_specs = BTreeSet::new();
    let mut expected_guest_move_routes = BTreeSet::new();
    for spec in specs {
        let normalized = (
            spec.method.as_str().to_owned(),
            normalize_template_path(spec.path),
        );
        match spec.web_proxy {
            WebProxyPolicy::Parameterized => {
                for segment in spec.path.split('/') {
                    if let Some(param) = segment
                        .strip_prefix('{')
                        .and_then(|rest| rest.strip_suffix('}'))
                    {
                        if !matches!(param, "name" | "pane" | "id") {
                            return Err(format!(
                                "web-proxy parameterized rpc `{}` uses unsupported param `{{{param}}}`",
                                spec.id
                            ));
                        }
                        if param == "id" {
                            if !id_param_specs.contains(spec.id) {
                                return Err(format!(
                                    "web-proxy parameterized rpc `{}` (`{}`) missing from validate_rpc_path_params",
                                    spec.id, spec.path
                                ));
                            }
                            expected_id_specs.insert(spec.id.to_owned());
                        }
                    }
                }
                if spec.id.starts_with("fleet.placement.guest_move.") {
                    expected_guest_move_routes.insert(normalized);
                }
            }
            WebProxyPolicy::ExactPath => {
                if id_param_specs.contains(spec.id) {
                    return Err(format!(
                        "ExactPath rpc `{}` unexpectedly listed in validate_rpc_path_params",
                        spec.id
                    ));
                }
                if spec.id.starts_with("fleet.placement.guest_move.") {
                    expected_guest_move_routes.insert(normalized);
                }
            }
            WebProxyPolicy::Denied => {
                if id_param_specs.contains(spec.id) {
                    return Err(format!(
                        "web-proxy DENIED rpc `{}` leaked into validate_rpc_path_params",
                        spec.id
                    ));
                }
                if guest_move_routes.contains(&normalized) {
                    return Err(format!(
                        "web-proxy DENIED rpc `{} {}` leaked into guest_move upstream_path",
                        spec.method.as_str(),
                        spec.path
                    ));
                }
            }
        }
    }

    for spec_id in id_param_specs {
        if !expected_id_specs.contains(spec_id) {
            return Err(format!(
                "unregistered or non-id web-proxy spec `{spec_id}` in validate_rpc_path_params"
            ));
        }
    }

    for route in &expected_guest_move_routes {
        if !guest_move_routes.contains(route) {
            return Err(format!(
                "registered guest-move RPC `{} {}` missing from kiln-web-service/src/guest_move.rs",
                route.0, route.1
            ));
        }
    }
    for route in guest_move_routes {
        if !expected_guest_move_routes.contains(route) {
            return Err(format!(
                "unregistered guest-move proxy route `{} {}` not present in FLEET_RPC_REGISTRY",
                route.0, route.1
            ));
        }
    }
    Ok(())
}

fn authority_fleet_map() -> BTreeMap<String, EntryClass> {
    ENTRY_POINTS
        .iter()
        .filter(|entry| entry.path == FLEET_API)
        .map(|entry| (entry.item.to_owned(), entry.class))
        .collect()
}

// r[verify kiln.fleet.rpc_registry.catalog]
// r[verify kiln.fleet.rpc_registry.authority_parity]
#[test]
fn registry_has_exact_bidirectional_parity_with_authority_entry_points() -> TestResult {
    validate_rpc_registry(FLEET_RPC_REGISTRY)?;
    assert_eq!(FLEET_RPC_REGISTRY.len(), FleetRpcId::COUNT);
    assert_eq!(FLEET_RPC_REGISTRY.len(), 117);
    let authority = authority_fleet_map();
    assert_eq!(authority.len(), FLEET_RPC_REGISTRY.len());
    check_authority_parity(FLEET_RPC_REGISTRY, &authority)
}

// r[verify kiln.fleet.rpc_registry.surface_parity]
#[test]
fn registry_has_exact_bidirectional_parity_with_api_service_route() -> TestResult {
    let api_routes = extract_api_routes()?;
    assert_eq!(api_routes.len(), FLEET_RPC_REGISTRY.len());
    check_api_route_parity(FLEET_RPC_REGISTRY, &api_routes)?;

    // Also verify live lookup_rpc_route & match_rpc_endpoint resolve every single registered route.
    for spec in FLEET_RPC_REGISTRY {
        let concrete = concrete_sample_path(spec.path);
        let matched = lookup_rpc_route(spec.method.as_str(), &concrete).ok_or_else(|| {
            format!(
                "lookup_rpc_route failed for {} {concrete}",
                spec.method.as_str()
            )
        })?;
        assert_eq!(matched.id, spec.id);
        let validated = match_rpc_endpoint(spec.method.as_str(), &concrete, None)
            .map_err(|(_, _, msg)| format!("match_rpc_endpoint failed for {}: {msg}", spec.id))?;
        assert_eq!(validated.map(|s| s.id), Some(spec.id));
    }
    Ok(())
}

// r[verify kiln.fleet.rpc_registry.surface_parity]
#[test]
fn registry_has_exact_bidirectional_parity_with_mcp_tools_list() -> TestResult {
    let mcp_tools = extract_live_mcp_tools()?;
    // 100% MCP parity: every single registered FleetRpcId MUST have an MCP tool.
    for spec in FLEET_RPC_REGISTRY {
        assert!(
            spec.mcp_tool.is_some(),
            "100% MCP parity violated: FleetRpcSpec `{}` ({} {}) has mcp_tool = None",
            spec.id,
            spec.method.as_str(),
            spec.path
        );
    }
    assert_eq!(
        mcp_tools.len(),
        FleetRpcId::COUNT,
        "live MCP tools/list must expose 100% ({}) of FleetRpcId routes",
        FleetRpcId::COUNT
    );
    check_mcp_tool_parity(FLEET_RPC_REGISTRY, &mcp_tools)?;
    for tool in &mcp_tools {
        assert!(
            lookup_mcp_tool(tool).is_some(),
            "lookup_mcp_tool failed for live tool `{tool}`"
        );
        // 100% ACP parity: every registered MCP tool must also route via ACP `/call <tool>`.
        let cfg = kiln_fleet_core::acp::AcpSessionConfig::default();
        let action = kiln_fleet_core::acp::parse_acp_prompt(&format!("/call {tool} {{}}"), &cfg);
        assert!(
            matches!(
                action,
                kiln_fleet_core::acp::AcpPromptAction::InvokeRpc { ref tool_name, .. }
                    if tool_name == tool
            ),
            "100% ACP parity violated: `/call {tool}` did not route to InvokeRpc"
        );
    }
    Ok(())
}

// r[verify kiln.fleet.rpc_registry.surface_parity]
#[test]
fn registry_cli_subcommands_are_all_documented_in_cli_usage() -> TestResult {
    check_cli_usage_parity(FLEET_RPC_REGISTRY, USAGE)
}

// r[verify kiln.fleet.rpc_registry.proxy_parity]
#[test]
fn registry_has_exact_bidirectional_parity_with_web_service_proxy_allowlist() -> TestResult {
    let id_param_specs = extract_web_proxy_id_specs()?;
    let guest_move_routes = extract_guest_move_proxy_routes()?;
    check_web_proxy_parity(
        FLEET_RPC_REGISTRY,
        WEB_FLEET_SOURCE,
        &id_param_specs,
        &guest_move_routes,
    )?;

    for spec in FLEET_RPC_REGISTRY {
        let concrete = concrete_sample_path(spec.path);
        let admitted = is_web_proxy_admitted(spec.method, &concrete);
        let expected = matches!(
            spec.web_proxy,
            WebProxyPolicy::ExactPath | WebProxyPolicy::Parameterized
        );
        assert_eq!(
            admitted, expected,
            "is_web_proxy_admitted mismatch for `{}` ({concrete})",
            spec.id
        );
    }
    Ok(())
}

// r[verify kiln.fleet.rpc_registry.query_bounds]
// r[verify kiln.fleet.rpc_registry.query_bounds.rejected]
#[test]
fn match_rpc_endpoint_enforces_query_bounds_positive_and_negative() -> TestResult {
    // Positive query bounds across parameterized query routes.
    for (method, path, query, expected_id) in [
        (
            "GET",
            "/v1/watch",
            Some("since=0&format=sse&wait_ms=5000"),
            "fleet.watch",
        ),
        (
            "GET",
            "/v1/version",
            Some(
                "after=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef&wait_ms=1000",
            ),
            "fleet.version",
        ),
        (
            "GET",
            "/v1/claims",
            Some("include=foreign,expired"),
            "fleet.claims.list",
        ),
        (
            "GET",
            "/v1/attempts/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/pane",
            Some("lines=250"),
            "fleet.attempts.pane",
        ),
        (
            "POST",
            "/v1/machines/aspen3/windows/w1:p1/capture",
            Some("lines=40&format=ansi&source=visible"),
            "fleet.machines.windows.capture",
        ),
        (
            "GET",
            "/v1/swarms/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/board",
            Some("since=2&limit=10&seqs=1,2,3&member=author-1"),
            "fleet.swarms.board.read",
        ),
        (
            "GET",
            "/v1/swarms/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/graph",
            Some("up_to_seq=5"),
            "fleet.swarms.graph",
        ),
        (
            "GET",
            "/v1/cairn/changes",
            Some("repository=onixresearch/kiln&include_archived=true"),
            "fleet.cairn.changes",
        ),
        (
            "GET",
            "/v1/cairn/detail",
            Some("repository=onixresearch/kiln&change=add-api&archived=false"),
            "fleet.cairn.detail",
        ),
        (
            "GET",
            "/v1/watch",
            Some("since=0&repo=onixresearch/kiln"),
            "fleet.watch",
        ),
        (
            "GET",
            "/v1/work",
            Some("repo=onixresearch/kiln&owner=alice&tenant=team-alpha&mine=true"),
            "fleet.work.list",
        ),
        (
            "GET",
            "/v1/windows",
            Some("machine=aspen3&connection=alice-local&owner=alice@onix.dev"),
            "fleet.windows.list",
        ),
        (
            "GET",
            "/v1/machines/aspen3/windows",
            Some("connection=alice-local"),
            "fleet.machines.windows.list",
        ),
        (
            "POST",
            "/v1/machines/aspen3/windows/w1:p1/capture",
            Some("lines=40&format=ansi&source=visible&connection=alice-local"),
            "fleet.machines.windows.capture",
        ),
        (
            "POST",
            "/v1/machines/aspen3/windows/w1:p1/send",
            Some("connection=alice-local"),
            "fleet.machines.windows.send",
        ),
        (
            "POST",
            "/v1/machines/aspen3/windows/w1:p1/keys",
            Some("connection=all"),
            "fleet.machines.windows.keys",
        ),
        (
            "POST",
            "/v1/machines/aspen3/windows/w1:p1/interrupt",
            Some("connection=alice-local"),
            "fleet.machines.windows.interrupt",
        ),
        (
            "GET",
            "/v1/machines/aspen3/windows/w1:p1/stream",
            Some("history=500&observe=true&connection=alice-local"),
            "fleet.machines.windows.stream",
        ),
    ] {
        let matched = match_rpc_endpoint(method, path, query)
            .map_err(|(_, _, msg)| format!("unexpected query rejection for {path}: {msg}"))?;
        assert_eq!(matched.map(|s| s.id), Some(expected_id));
    }

    // Negative query bounds: unknown keys, out-of-range integers, invalid formats, query on no-query routes.
    for (method, path, query) in [
        ("GET", "/v1/health", Some("unexpected=1")),
        ("GET", "/v1/repositories", Some("machine=aspen3")),
        ("GET", "/v1/watch", Some("wait_ms=99999")),
        ("GET", "/v1/watch", Some("format=xml")),
        ("GET", "/v1/watch", Some("bogus=1")),
        ("GET", "/v1/version", Some("after=not-hex")),
        ("GET", "/v1/version", Some("wait_ms=30001")),
        ("GET", "/v1/claims", Some("")),
        ("GET", "/v1/claims", Some("include=foreign,foreign")),
        ("GET", "/v1/claims", Some("other=1")),
        (
            "GET",
            "/v1/attempts/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/pane",
            Some("lines=0"),
        ),
        (
            "GET",
            "/v1/attempts/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/pane",
            Some("lines=1001"),
        ),
        (
            "POST",
            "/v1/machines/aspen3/windows/w1:p1/capture",
            Some("format=html"),
        ),
        (
            "GET",
            "/v1/swarms/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/graph",
            Some("unknown=1"),
        ),
        ("GET", "/v1/projects", Some("unexpected=1")),
        ("GET", "/v1/cairn/changes", Some("include_archived=maybe")),
        ("GET", "/v1/cairn/changes", Some("repository=../bad")),
        ("GET", "/v1/cairn/detail", Some("change=../bad")),
        ("GET", "/v1/cairn/detail", Some("unknown=1")),
        ("GET", "/v1/watch", Some("repo=../escape")),
        ("GET", "/v1/work", Some("repo=../escape")),
        ("GET", "/v1/work", Some("tenant=BAD_TENANT!")),
        ("GET", "/v1/work", Some("mine=maybe")),
        ("GET", "/v1/work", Some("unknown=1")),
        ("GET", "/v1/windows", Some("machine=Aspen3")),
        ("GET", "/v1/windows", Some("unknown=1")),
        (
            "GET",
            "/v1/machines/aspen3/windows/w1:p1/stream",
            Some("history=5001"),
        ),
        (
            "GET",
            "/v1/machines/aspen3/windows/w1:p1/stream",
            Some("observe=yes"),
        ),
        ("GET", "/v1/whoami", Some("unexpected=1")),
        ("GET", "/v1/presence", Some("unexpected=1")),
        ("GET", "/v1/fairness", Some("unexpected=1")),
        ("POST", "/v1/claims/renew-session", Some("unexpected=1")),
        ("GET", "/v1/slurm/status", Some("unexpected=1")),
        ("POST", "/v1/slurm/submit", Some("unexpected=1")),
        ("POST", "/v1/projects/sync-cairns", Some("unexpected=1")),
        ("POST", "/v1/slurm/cairn-dag/launch", Some("unexpected=1")),
        ("GET", "/v1/hc/connections", Some("unexpected=1")),
        ("POST", "/v1/hc/connections/register", Some("unexpected=1")),
        ("POST", "/v1/hc/connections/remove", Some("unexpected=1")),
        ("GET", "/v1/merge-train/status", Some("unexpected=1")),
        ("POST", "/v1/merge-train/flush", Some("unexpected=1")),
        ("GET", "/v1/windows", Some("connection=../escape")),
        ("GET", "/v1/windows", Some("owner=bad owner!")),
        (
            "GET",
            "/v1/machines/aspen3/windows",
            Some("connection=../escape"),
        ),
        (
            "POST",
            "/v1/machines/aspen3/windows/w1:p1/send",
            Some("connection=../escape"),
        ),
        (
            "GET",
            "/v1/machines/aspen3/windows/w1:p1/stream",
            Some("connection=../escape"),
        ),
    ] {
        let err = match_rpc_endpoint(method, path, query);
        assert!(
            matches!(err, Err((400, "fleet_query", _))),
            "expected 400 fleet_query for {method} {path}?{query:?}, got {err:?}"
        );
    }

    // Unregistered routes return Ok(None) (leaving exact 404/405 semantics to Service::route).
    assert_eq!(
        match_rpc_endpoint("GET", "/v1/synthetic/unregistered", None),
        Ok(None)
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/synthetic/unregistered"),
        None
    );
    Ok(())
}

// r[verify kiln.fleet.rpc_registry.surface_parity.drift_rejected]
#[test]
fn conformance_checker_rejects_unregistered_routes_and_access_tier_mismatches() -> TestResult {
    // 1. Unregistered synthetic route injected into api.rs Service::route must be rejected.
    let mut drifted_api = extract_api_routes()?;
    drifted_api.insert(("POST".to_owned(), "/v1/synthetic/unregistered".to_owned()));
    let api_err = check_api_route_parity(FLEET_RPC_REGISTRY, &drifted_api);
    assert!(
        api_err
            .as_ref()
            .is_err_and(|msg| msg.contains("/v1/synthetic/unregistered")),
        "expected unregistered api route rejection, got {api_err:?}"
    );

    // 2. Unregistered synthetic route injected into web proxy allowlist must be rejected.
    let mut drifted_proxy_ids = extract_web_proxy_id_specs()?;
    let guest_move_routes = extract_guest_move_proxy_routes()?;
    drifted_proxy_ids.insert("fleet.synthetic.leaked".to_owned());
    let proxy_err = check_web_proxy_parity(
        FLEET_RPC_REGISTRY,
        WEB_FLEET_SOURCE,
        &drifted_proxy_ids,
        &guest_move_routes,
    );
    assert!(
        proxy_err
            .as_ref()
            .is_err_and(|msg| msg.contains("fleet.synthetic.leaked")),
        "expected unregistered web proxy rejection, got {proxy_err:?}"
    );

    // 3. WebProxyPolicy::Denied route leaked into web proxy allowlist must be rejected.
    let mut leaked_denied_ids = extract_web_proxy_id_specs()?;
    leaked_denied_ids.insert("fleet.claims.widen".to_owned());
    let denied_err = check_web_proxy_parity(
        FLEET_RPC_REGISTRY,
        WEB_FLEET_SOURCE,
        &leaked_denied_ids,
        &guest_move_routes,
    );
    assert!(
        denied_err.as_ref().is_err_and(|msg| msg.contains("DENIED")),
        "expected denied proxy leak rejection, got {denied_err:?}"
    );

    // 3b. Unregistered guest-move route injected into guest_move.rs must be rejected.
    let base_proxy_ids = extract_web_proxy_id_specs()?;
    let mut drifted_guest_move = extract_guest_move_proxy_routes()?;
    drifted_guest_move.insert((
        "POST".to_owned(),
        "/v1/placement/guest-move/synthetic".to_owned(),
    ));
    let guest_move_err = check_web_proxy_parity(
        FLEET_RPC_REGISTRY,
        WEB_FLEET_SOURCE,
        &base_proxy_ids,
        &drifted_guest_move,
    );
    assert!(
        guest_move_err
            .as_ref()
            .is_err_and(|msg| msg.contains("/v1/placement/guest-move/synthetic")),
        "expected unregistered guest-move proxy rejection, got {guest_move_err:?}"
    );

    // 4. Unregistered synthetic MCP tool must be rejected.
    let mut drifted_mcp = extract_live_mcp_tools()?;
    drifted_mcp.insert("kiln_synthetic_unregistered".to_owned());
    let mcp_err = check_mcp_tool_parity(FLEET_RPC_REGISTRY, &drifted_mcp);
    assert!(
        mcp_err
            .as_ref()
            .is_err_and(|msg| msg.contains("kiln_synthetic_unregistered")),
        "expected unregistered MCP tool rejection, got {mcp_err:?}"
    );

    // 5. Missing CLI subcommand in USAGE must be rejected.
    let cli_err = check_cli_usage_parity(FLEET_RPC_REGISTRY, "usage:\n  kiln-fleet claims\n");
    assert!(
        cli_err.is_err(),
        "expected missing CLI subcommand rejection"
    );

    // 6. Unregistered route injected into authority ENTRY_POINTS must be rejected.
    let mut drifted_authority = authority_fleet_map();
    drifted_authority.insert(
        "POST /v1/synthetic/unregistered".to_owned(),
        EntryClass::OperatorConfig,
    );
    let auth_unregistered = check_authority_parity(FLEET_RPC_REGISTRY, &drifted_authority);
    assert!(
        auth_unregistered
            .as_ref()
            .is_err_and(|msg| msg.contains("/v1/synthetic/unregistered")),
        "expected unregistered authority route rejection, got {auth_unregistered:?}"
    );

    // 7. Mismatched AccessTier vs EntryClass must be rejected (both directions).
    let mut mismatched_read = authority_fleet_map();
    mismatched_read.insert("GET /v1/health".to_owned(), EntryClass::OperatorConfig);
    let tier_err_read = check_authority_parity(FLEET_RPC_REGISTRY, &mismatched_read);
    assert!(
        tier_err_read.as_ref().is_err_and(
            |msg| msg.contains("access tier mismatch") && msg.contains("GET /v1/health")
        ),
        "expected AccessTier mismatch rejection on GET /v1/health, got {tier_err_read:?}"
    );

    let mut mismatched_write = authority_fleet_map();
    mismatched_write.insert(
        "POST /v1/machines/{name}/cordon".to_owned(),
        EntryClass::ObservationOnly,
    );
    let tier_err_write = check_authority_parity(FLEET_RPC_REGISTRY, &mismatched_write);
    assert!(
        tier_err_write.as_ref().is_err_and(|msg| {
            msg.contains("access tier mismatch") && msg.contains("POST /v1/machines/{name}/cordon")
        }),
        "expected AccessTier mismatch rejection on POST /v1/machines/{{name}}/cordon, got {tier_err_write:?}"
    );

    Ok(())
}
