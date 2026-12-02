pub type TestResult = Result<(), String>;
pub type NormalizedRoute = (String, String);

const MAX_DIR_VISITS: usize = 256;
const MAX_DIR_ENTRIES: usize = 1024;
const API_SOURCE_STEMS: &[&str] = &[
    "src/api",
    "src/gateway",
    "src/service/api",
    "src/service/endpoints",
];

fn collect_dir_entries(dir: &std::path::Path) -> Result<Vec<std::path::PathBuf>, String> {
    let entries =
        std::fs::read_dir(dir).map_err(|err| format!("failed to read {}: {err}", dir.display()))?;
    let mut paths = Vec::with_capacity(MAX_DIR_ENTRIES);
    for entry in entries.take(MAX_DIR_ENTRIES) {
        let entry = entry.map_err(|err| format!("failed to read dir entry: {err}"))?;
        paths.push(entry.path());
    }
    paths.sort();
    Ok(paths)
}

pub fn read_rust_path_or_dir_opt(
    base: &std::path::Path,
    rel_stem: &str,
) -> Result<Option<String>, String> {
    let file_path = base.join(format!("{rel_stem}.rs"));
    if file_path.is_file() {
        let content = std::fs::read_to_string(&file_path)
            .map_err(|err| format!("failed to read {}: {err}", file_path.display()))?;
        return Ok(Some(content));
    }
    let dir_path = base.join(rel_stem);
    if !dir_path.is_dir() {
        return Ok(None);
    }
    let mut collected = String::new();
    let mut stack = Vec::with_capacity(MAX_DIR_VISITS);
    stack.push(dir_path);
    for _ in 0..MAX_DIR_VISITS {
        let Some(dir) = stack.pop() else {
            break;
        };
        for path in collect_dir_entries(&dir)? {
            if path.is_dir() && stack.len() < MAX_DIR_VISITS {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let body = std::fs::read_to_string(&path)
                    .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
                collected.push_str(&body);
                collected.push('\n');
            }
        }
    }
    Ok(Some(collected))
}

pub fn read_rust_path_or_dir(base: &std::path::Path, rel_stem: &str) -> Result<String, String> {
    read_rust_path_or_dir_opt(base, rel_stem)?.ok_or_else(|| {
        format!(
            "neither {} nor {} exists",
            base.join(format!("{rel_stem}.rs")).display(),
            base.join(rel_stem).display()
        )
    })
}

pub fn api_source() -> Result<String, String> {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut combined = String::new();
    let mut has_any = false;
    for stem in API_SOURCE_STEMS {
        if let Some(body) = read_rust_path_or_dir_opt(manifest_dir, stem)? {
            has_any = true;
            combined.push_str(&body);
            combined.push('\n');
        }
    }
    if !has_any {
        return Err(format!(
            "none of {:?} exist under {}",
            API_SOURCE_STEMS,
            manifest_dir.display()
        ));
    }
    Ok(combined)
}

fn web_crate_dir() -> Result<std::path::PathBuf, String> {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let crates_dir = manifest_dir
        .parent()
        .ok_or_else(|| "CARGO_MANIFEST_DIR has no parent directory".to_owned())?;
    Ok(crates_dir.join("kiln-web-service"))
}

pub fn web_fleet_source() -> Result<String, String> {
    read_rust_path_or_dir(&web_crate_dir()?, "src/fleet")
}

pub fn web_guest_move_source() -> Result<String, String> {
    read_rust_path_or_dir(&web_crate_dir()?, "src/guest_move")
}

pub fn normalize_template_path(template: &str) -> String {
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

pub fn concrete_sample_path(template: &str) -> String {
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

pub fn access_matches_entry_class(
    spec: &kiln_fleet_core::rpc_registry::FleetRpcSpec,
    class: kiln_impl_core::authority::EntryClass,
) -> bool {
    matches!(
        (spec.access, class),
        (
            kiln_fleet_core::rpc_registry::AccessTier::PublicRead,
            kiln_impl_core::authority::EntryClass::ObservationOnly,
        ) | (
            kiln_fleet_core::rpc_registry::AccessTier::PeerWrite
                | kiln_fleet_core::rpc_registry::AccessTier::OperatorWrite,
            kiln_impl_core::authority::EntryClass::Protected(_)
                | kiln_impl_core::authority::EntryClass::Reconcile(_)
                | kiln_impl_core::authority::EntryClass::OperatorConfig,
        )
    ) || (spec.access == kiln_fleet_core::rpc_registry::AccessTier::OperatorWrite
        && class == kiln_impl_core::authority::EntryClass::ObservationOnly
        && spec.path.starts_with("/v1/placement/"))
}

pub fn authority_fleet_map()
-> std::collections::BTreeMap<String, kiln_impl_core::authority::EntryClass> {
    kiln_impl_core::authority::ENTRY_POINTS
        .iter()
        .filter(|entry| entry.path == kiln_impl_core::authority::FLEET_API)
        .map(|entry| (entry.item.to_owned(), entry.class))
        .collect()
}

pub fn extract_web_proxy_id_specs() -> Result<std::collections::BTreeSet<String>, String> {
    let web_fleet = web_fleet_source()?;
    if !web_fleet.contains("FleetRpcId::from_spec_id(spec.id)")
        || !web_fleet.contains("route.validate_path_params(concrete_path)")
        || !web_fleet.contains("match route.query_kind()")
    {
        return Err(
            "kiln-web-service/src/fleet.rs must delegate path-param and query validation exhaustively to FleetRpcId"
                .to_owned(),
        );
    }
    let mut ids = std::collections::BTreeSet::new();
    for &route in &kiln_fleet_core::routes::FleetRpcId::ALL {
        let spec = route.spec();
        if spec.web_proxy == kiln_fleet_core::rpc_registry::WebProxyPolicy::Parameterized
            && route.id_param_kind() != kiln_fleet_core::routes::IdParamKind::None
        {
            ids.insert(spec.id.to_owned());
        }
    }
    Ok(ids)
}

pub fn extract_guest_move_proxy_routes()
-> Result<std::collections::BTreeSet<NormalizedRoute>, String> {
    let guest_move = web_guest_move_source()?;
    crate::scan::extract_match_arms(
        &guest_move,
        "match (method, segments.as_slice()) {",
        "_ => None,",
    )
}

pub fn extract_live_mcp_tools() -> Result<std::collections::BTreeSet<String>, String> {
    let client = kiln_fleet::client::ApiClient::new("http://127.0.0.1:1")?;
    let mut server = kiln_fleet::mcp::McpServer::new(client, None);
    let reply = server
        .handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
        .ok_or_else(|| "MCP tools/list returned no reply".to_owned())?;
    let parsed: serde_json::Value =
        serde_json::from_str(&reply).map_err(|err| format!("invalid tools/list JSON: {err}"))?;
    let tools = parsed
        .pointer("/result/tools")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "missing /result/tools array".to_owned())?;
    let mut names = std::collections::BTreeSet::new();
    for tool in tools {
        let name = tool
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "tool entry missing string name".to_owned())?;
        if !names.insert(name.to_owned()) {
            return Err(format!("duplicate MCP tool `{name}` in tools/list"));
        }
    }
    Ok(names)
}
