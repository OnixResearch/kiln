//! Static Raft replication and leader-fencing coverage gate for every
//! mutating `/v1/*` route in `kiln-fleet`.
//!
//! Cross-checks `kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY` AND parses
//! `dispatch_v1` across ALL HTTP methods (rejecting unexpected wildcard or
//! non-GET catch-all arms), parses `Service::apply_replicated` into an exact
//! `(method, path) -> handler` map, strips both `//` and `/* */` comments (plus
//! string literals for call checks), and enforces that:
//! 1. Every `Replicated` route wraps its mutation in `admit_replicated` /
//!    `admit_replicated_prepared` / `cluster.verify_leader()` + `cluster.commit()`
//!    with zero direct local store writes in the wrapper, AND has an exact
//!    matching `(method, path)` arm in `Service::apply_replicated` calling the
//!    matching apply handler.
//! 2. Every `LeaderFencedExternal` route (including `POST /v1/triggers/*`)
//!    enforces `self.require_leader_fence()` in comment- and string-stripped code.
//! 3. Every `ReadOnlyOrStateless` non-GET route performs no durable store writes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

fn read_src(rel: &str) -> Result<String, String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))
}

/// Strip `//` line comments and nested `/* ... */` block comments while keeping
/// string literals intact (used before structural Rust parsing).
fn strip_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    let mut block_depth = 0usize;
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        let next = bytes.get(i.saturating_add(1)).copied().unwrap_or(0);
        if block_depth > 0 {
            if b == b'/' && next == b'*' {
                block_depth = block_depth.saturating_add(1);
                i = i.saturating_add(2);
                continue;
            }
            if b == b'*' && next == b'/' {
                block_depth = block_depth.saturating_sub(1);
                i = i.saturating_add(2);
                continue;
            }
            if b == b'\n' {
                out.push('\n');
            }
            i = i.saturating_add(1);
            continue;
        }
        if in_string {
            if b == b'\\' && i.saturating_add(1) < bytes.len() {
                out.push(char::from(b));
                out.push(char::from(next));
                i = i.saturating_add(2);
                continue;
            }
            if b == b'"' {
                in_string = false;
            }
            out.push(char::from(b));
            i = i.saturating_add(1);
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push('"');
            i = i.saturating_add(1);
            continue;
        }
        if b == b'/' && next == b'/' {
            i = i.saturating_add(2);
            while i < bytes.len() && bytes.get(i).copied() != Some(b'\n') {
                i = i.saturating_add(1);
            }
            continue;
        }
        if b == b'/' && next == b'*' {
            block_depth = 1;
            i = i.saturating_add(2);
            continue;
        }
        // Preserve multi-byte UTF-8 characters safely.
        if let Some(ch) = src.get(i..).and_then(|tail| tail.chars().next()) {
            out.push(ch);
            i = i.saturating_add(ch.len_utf8());
        } else {
            break;
        }
    }
    out
}

/// Strip comments AND replace string literal contents with empty `""` so
/// identifier/call searches cannot be fooled by strings or comments.
fn strip_comments_and_strings(src: &str) -> String {
    let no_comments = strip_comments(src);
    let mut out = String::with_capacity(no_comments.len());
    let mut chars = no_comments.chars().peekable();
    let mut in_string = false;
    while let Some(ch) = chars.next() {
        if in_string {
            if ch == '\\' {
                let _ = chars.next();
            } else if ch == '"' {
                in_string = false;
                out.push('"');
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push('"');
            continue;
        }
        out.push(ch);
    }
    out
}

/// Extract `fn <name>(...) -> ... { <body> }` blocks from comment-stripped Rust source.
fn extract_fn_bodies(src: &str) -> BTreeMap<String, String> {
    let clean = strip_comments(src);
    let mut map = BTreeMap::new();
    let mut search_from = 0usize;
    while let Some(rel) = clean.get(search_from..).and_then(|s| s.find("fn ")) {
        let fn_pos = search_from.saturating_add(rel);
        let prev = fn_pos
            .checked_sub(1)
            .and_then(|idx| clean.as_bytes().get(idx))
            .copied();
        let is_word_start = prev.is_none_or(|b| !(b.is_ascii_alphanumeric() || b == b'_'));
        if !is_word_start {
            search_from = fn_pos.saturating_add(3);
            continue;
        }
        let name_start = fn_pos.saturating_add(3);
        let rest = clean.get(name_start..).unwrap_or_default();
        let name_end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(0);
        let name = rest.get(..name_end).unwrap_or_default();
        if name.is_empty() {
            search_from = name_start;
            continue;
        }
        let after_name = rest.get(name_end..).unwrap_or_default();
        if !after_name.trim_start().starts_with('(') {
            search_from = name_start.saturating_add(name_end);
            continue;
        }
        let Some(open_rel) = after_name.find('{') else {
            break;
        };
        let open_pos = name_start.saturating_add(name_end).saturating_add(open_rel);
        let Some(close_pos) = find_matching_delim(&clean, open_pos, '{', '}') else {
            break;
        };
        if let Some(body) = clean.get(open_pos.saturating_add(1)..close_pos) {
            map.insert(name.to_owned(), body.to_owned());
        }
        search_from = close_pos.saturating_add(1);
    }
    map
}

fn find_matching_delim(s: &str, open_pos: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, ch) in s.get(open_pos..)?.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            c if c == open => depth = depth.saturating_add(1),
            c if c == close => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(open_pos.saturating_add(offset));
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level(s: &str, delim: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let (mut paren, mut bracket, mut brace) = (0usize, 0usize, 0usize);
    let mut in_string = false;
    let mut escaped = false;
    for ch in s.chars() {
        if in_string {
            cur.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_string = true;
                cur.push(ch);
            }
            '(' => {
                paren = paren.saturating_add(1);
                cur.push(ch);
            }
            ')' => {
                paren = paren.saturating_sub(1);
                cur.push(ch);
            }
            '[' => {
                bracket = bracket.saturating_add(1);
                cur.push(ch);
            }
            ']' => {
                bracket = bracket.saturating_sub(1);
                cur.push(ch);
            }
            '{' => {
                brace = brace.saturating_add(1);
                cur.push(ch);
            }
            '}' => {
                brace = brace.saturating_sub(1);
                cur.push(ch);
            }
            c if c == delim && paren == 0 && bracket == 0 && brace == 0 => {
                parts.push(cur.trim().to_owned());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        parts.push(cur.trim().to_owned());
    }
    parts
}

fn split_match_arms(body: &str) -> Vec<String> {
    let mut arms = Vec::new();
    let mut cur = String::new();
    let (mut paren, mut bracket, mut brace) = (0usize, 0usize, 0usize);
    let mut in_string = false;
    let mut escaped = false;
    let mut seen_arrow = false;
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars.get(i).copied().unwrap_or(' ');
        if in_string {
            cur.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i = i.saturating_add(1);
            continue;
        }
        if ch == '"' {
            in_string = true;
            cur.push(ch);
            i = i.saturating_add(1);
            continue;
        }
        if ch == '='
            && chars.get(i.saturating_add(1)).copied() == Some('>')
            && paren == 0
            && bracket == 0
            && brace == 0
        {
            seen_arrow = true;
            cur.push('=');
            cur.push('>');
            i = i.saturating_add(2);
            continue;
        }
        match ch {
            '(' => {
                paren = paren.saturating_add(1);
                cur.push(ch);
            }
            ')' => {
                paren = paren.saturating_sub(1);
                cur.push(ch);
            }
            '[' => {
                bracket = bracket.saturating_add(1);
                cur.push(ch);
            }
            ']' => {
                bracket = bracket.saturating_sub(1);
                cur.push(ch);
            }
            '{' => {
                brace = brace.saturating_add(1);
                cur.push(ch);
            }
            '}' => {
                brace = brace.saturating_sub(1);
                cur.push(ch);
                if seen_arrow && paren == 0 && bracket == 0 && brace == 0 {
                    let next_non_ws = chars
                        .get(i.saturating_add(1)..)
                        .and_then(|tail| tail.iter().find(|c| !c.is_whitespace()))
                        .copied();
                    if next_non_ws != Some(',') {
                        arms.push(cur.trim().to_owned());
                        cur.clear();
                        seen_arrow = false;
                    }
                }
            }
            ',' if seen_arrow && paren == 0 && bracket == 0 && brace == 0 => {
                arms.push(cur.trim().to_owned());
                cur.clear();
                seen_arrow = false;
            }
            _ => cur.push(ch),
        }
        i = i.saturating_add(1);
    }
    if !cur.trim().is_empty() {
        arms.push(cur.trim().to_owned());
    }
    arms
}

fn split_arrow(arm: &str) -> Option<(String, String)> {
    let (mut paren, mut bracket, mut brace) = (0usize, 0usize, 0usize);
    let mut in_string = false;
    let mut escaped = false;
    let bytes = arm.as_bytes();
    for (idx, ch) in arm.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '(' => paren = paren.saturating_add(1),
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket = bracket.saturating_add(1),
            ']' => bracket = bracket.saturating_sub(1),
            '{' => brace = brace.saturating_add(1),
            '}' => brace = brace.saturating_sub(1),
            '=' if paren == 0
                && bracket == 0
                && brace == 0
                && bytes.get(idx.saturating_add(1)) == Some(&b'>') =>
            {
                let lhs = arm.get(..idx)?.trim().to_owned();
                let rhs = arm.get(idx.saturating_add(2)..)?.trim().to_owned();
                return Some((lhs, rhs));
            }
            _ => {}
        }
    }
    None
}

fn parse_match_arms(fn_body: &str) -> Vec<(String, String)> {
    let Some(match_pos) = fn_body.find("match ") else {
        return Vec::new();
    };
    let Some(open_rel) = fn_body.get(match_pos..).and_then(|s| s.find('{')) else {
        return Vec::new();
    };
    let open_pos = match_pos.saturating_add(open_rel);
    let Some(close_pos) = find_matching_delim(fn_body, open_pos, '{', '}') else {
        return Vec::new();
    };
    let inner = fn_body
        .get(open_pos.saturating_add(1)..close_pos)
        .unwrap_or_default();
    split_match_arms(inner)
        .into_iter()
        .filter_map(|arm| split_arrow(&arm))
        .collect()
}

fn extract_quoted_alternatives(expr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_string = false;
    let mut cur = String::new();
    for ch in expr.chars() {
        if in_string {
            if ch == '"' {
                in_string = false;
                out.push(cur.clone());
                cur.clear();
            } else {
                cur.push(ch);
            }
        } else if ch == '"' {
            in_string = true;
        }
    }
    out
}

/// Extract EVERY `self.<ident>` call appearing in comment/string-stripped code.
fn extract_all_self_calls(code: &str) -> Vec<String> {
    let clean = strip_comments_and_strings(code);
    let mut calls = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = clean.get(from..).and_then(|s| s.find("self.")) {
        let start = from.saturating_add(rel).saturating_add(5);
        let tail = clean.get(start..).unwrap_or_default();
        let end = tail
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
            .unwrap_or(tail.len());
        let after = tail.get(end..).unwrap_or_default().trim_start();
        if let Some(ident) = tail.get(..end)
            && !ident.is_empty()
            && after.starts_with('(')
        {
            calls.push(ident.to_owned());
        }
        from = start.saturating_add(end);
    }
    calls
}

#[derive(Clone, Debug)]
struct SubArm {
    method: Option<String>,
    segment: String,
    handlers: Vec<String>,
    has_guard: bool,
}

fn collect_sub_dispatchers() -> Result<BTreeMap<String, Vec<SubArm>>, String> {
    let mut out = BTreeMap::new();
    for file in [
        "src/service/endpoints/core/mux/groups.rs",
        "src/service/endpoints/core/mux/ops.rs",
    ] {
        let src = read_src(file)?;
        for (fn_name, body) in extract_fn_bodies(&src) {
            let mut arms = Vec::new();
            for (pat, rhs) in parse_match_arms(&body) {
                let has_guard = pat.contains(" if ");
                let pat_base = pat.split(" if ").next().unwrap_or(pat.as_str()).trim();
                let handlers = extract_all_self_calls(&rhs);
                if let Some(inner) = pat_base
                    .strip_prefix("Some(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    for lit in extract_quoted_alternatives(inner) {
                        arms.push(SubArm {
                            method: None,
                            segment: lit,
                            handlers: handlers.clone(),
                            has_guard,
                        });
                    }
                } else if pat_base.starts_with('(') && pat_base.ends_with(')') {
                    let inner = pat_base
                        .get(1..pat_base.len().saturating_sub(1))
                        .unwrap_or_default();
                    let parts = split_top_level(inner, ',');
                    if let [first, second] = parts.as_slice() {
                        let methods = extract_quoted_alternatives(first);
                        let segs = extract_quoted_alternatives(second);
                        for m in &methods {
                            for s in &segs {
                                arms.push(SubArm {
                                    method: Some(m.clone()),
                                    segment: s.clone(),
                                    handlers: handlers.clone(),
                                    has_guard,
                                });
                            }
                        }
                    }
                }
            }
            if !arms.is_empty() {
                out.insert(fn_name, arms);
            }
        }
    }
    Ok(out)
}

/// Normalize path parameter names (`{id}`, `{name}`, `{pane}`, ...) to `{}` for
/// exact structural comparison between `FLEET_RPC_REGISTRY`, `dispatch_v1`, and
/// `apply_replicated`.
fn normalize_route_pattern(route: &str) -> String {
    let mut out = String::with_capacity(route.len());
    let mut in_brace = false;
    for ch in route.chars() {
        if in_brace {
            if ch == '}' {
                in_brace = false;
                out.push('}');
            }
        } else if ch == '{' {
            in_brace = true;
            out.push('{');
        } else {
            out.push(ch);
        }
    }
    out
}

type ExpandedPath = (Vec<String>, Option<String>);
type ExpandedRoutes = (BTreeMap<String, Option<String>>, Vec<String>);

fn expand_slice_pattern(slice_pat: &str) -> Result<Vec<ExpandedPath>, String> {
    let slice_trimmed = slice_pat.trim();
    if !(slice_trimmed.starts_with('[') && slice_trimmed.ends_with(']')) {
        return Err(format!("non-slice segment pattern `{slice_trimmed}`"));
    }
    let slice_inner = slice_trimmed
        .get(1..slice_trimmed.len().saturating_sub(1))
        .unwrap_or_default();
    let raw_segs = split_top_level(slice_inner, ',');
    let mut seg_choices: Vec<(bool, Vec<String>)> = Vec::new();
    for seg in raw_segs {
        let lits = extract_quoted_alternatives(&seg);
        if !lits.is_empty() {
            seg_choices.push((lits.len() > 1, lits));
        } else {
            let ident = seg.trim();
            seg_choices.push((false, vec![format!("{{{ident}}}")]));
        }
    }
    let mut paths: Vec<(Vec<String>, Option<String>)> = vec![(Vec::new(), None)];
    for (is_multi, choices) in seg_choices {
        let mut next = Vec::new();
        for (prefix, disc) in &paths {
            for choice in &choices {
                let mut segs = prefix.clone();
                segs.push(choice.clone());
                let next_disc = if is_multi {
                    Some(choice.clone())
                } else {
                    disc.clone()
                };
                next.push((segs, next_disc));
            }
        }
        paths = next;
    }
    Ok(paths)
}

/// Expand EVERY non-GET route in `dispatch_v1`, rejecting any unexpected
/// wildcard or non-literal method catch-all arms (fixes bypass 7a & 7d).
fn expand_dispatch_v1_mutating_routes() -> Result<ExpandedRoutes, String> {
    let sub_dispatchers = collect_sub_dispatchers()?;
    let mux_src = read_src("src/service/endpoints/core/mux/mod.rs")?;
    let bodies = extract_fn_bodies(&mux_src);
    let dispatch_body = bodies
        .get("dispatch_v1")
        .ok_or_else(|| "dispatch_v1 not found in mux/mod.rs".to_owned())?;

    let mut routes = BTreeMap::new();
    let mut violations = Vec::new();

    for (pat, rhs) in parse_match_arms(dispatch_body) {
        let guard = pat.split_once(" if ").map(|(_, g)| g.trim());
        let pat_no_guard = pat.split(" if ").next().unwrap_or(pat.as_str()).trim();
        // Allow ONLY the terminal 405 / 404 error fallback wildcard arms.
        if pat_no_guard == "_" {
            let clean_rhs = strip_comments_and_strings(&rhs);
            if !clean_rhs.starts_with("Err(") || !extract_all_self_calls(&rhs).is_empty() {
                violations.push(format!(
                    "dispatch_v1 wildcard arm `{pat}` must be a pure Err(...) fallback, got `{rhs}`"
                ));
            }
            continue;
        }
        if !(pat_no_guard.starts_with('(') && pat_no_guard.ends_with(')')) {
            violations.push(format!(
                "dispatch_v1 arm has unexpected non-tuple pattern `{pat}`"
            ));
            continue;
        }
        let inner = pat_no_guard
            .get(1..pat_no_guard.len().saturating_sub(1))
            .unwrap_or_default();
        let parts = split_top_level(inner, ',');
        let [method_pat, slice_pat] = parts.as_slice() else {
            violations.push(format!("dispatch_v1 arm has malformed tuple `{pat}`"));
            continue;
        };
        let methods = extract_quoted_alternatives(method_pat);
        if methods.is_empty() {
            // Non-literal method pattern (e.g. `(m, [...])` or `(_, [...])`): refuse!
            violations.push(format!(
                "dispatch_v1 arm `{pat}` uses a non-literal HTTP method pattern (bypass risk)"
            ));
            continue;
        }
        let non_get_methods: Vec<String> = methods
            .into_iter()
            .filter(|m| m != "GET" && m != "HEAD" && m != "OPTIONS")
            .collect();
        if non_get_methods.is_empty() {
            continue;
        }
        if let Some(guard_expr) = guard {
            let allowed_trailing_slash_guard =
                guard_expr == "!has_slash" && slice_pat.contains("\"windows\"");
            if !allowed_trailing_slash_guard {
                violations.push(format!(
                    "dispatch_v1 mutating arm `{pat}` uses disallowed match guard `if {guard_expr}` (duplicate/shadow bypass risk)"
                ));
            }
        }

        let rhs_calls = extract_all_self_calls(&rhs);
        if rhs_calls.len() != 1 {
            violations.push(format!(
                "dispatch_v1 mutating arm `{pat}` must invoke exactly one self.<fn>(...), found {rhs_calls:?}"
            ));
        }
        let direct_handler = rhs_calls.first().cloned();
        let paths = expand_slice_pattern(slice_pat)?;

        for method in &non_get_methods {
            for (segs, disc) in &paths {
                let route = format!("{method} /v1/{}", segs.join("/"));
                let resolved = match direct_handler.as_deref() {
                    Some(name) => match sub_dispatchers.get(name) {
                        Some(sub_arms) => {
                            let key = disc
                                .as_deref()
                                .or_else(|| segs.first().map(String::as_str))
                                .unwrap_or_default();
                            let matched: Vec<&SubArm> = sub_arms
                                .iter()
                                .filter(|arm| {
                                    arm.segment == key
                                        && arm.method.as_deref().is_none_or(|m| m == method)
                                })
                                .collect();
                            if matched.len() > 1 {
                                violations.push(format!(
                                    "{route}: sub-dispatcher `{name}` has {} duplicate arms for `{key}`",
                                    matched.len()
                                ));
                            }
                            match matched.first() {
                                Some(arm) => {
                                    if arm.has_guard {
                                        violations.push(format!(
                                            "{route}: sub-dispatcher `{name}` arm `{key}` must not use a match guard"
                                        ));
                                    }
                                    if arm.handlers.len() != 1 {
                                        violations.push(format!(
                                            "{route}: sub-dispatcher `{name}` arm `{key}` must call exactly one self.<fn>(...), found {:?}",
                                            arm.handlers
                                        ));
                                    }
                                    arm.handlers.first().cloned()
                                }
                                None => None,
                            }
                        }
                        None => Some(name.to_owned()),
                    },
                    None => None,
                };
                match routes.entry(route) {
                    std::collections::btree_map::Entry::Occupied(entry) => {
                        violations.push(format!(
                            "dispatch_v1 contains duplicate mutating route arm for `{}`",
                            entry.key()
                        ));
                    }
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(resolved);
                    }
                }
            }
        }
    }
    Ok((routes, violations))
}

/// Parse `Service::apply_replicated` into an EXACT map from normalized route
/// pattern (`"POST /v1/claims/{}/widen"`) to its exact handler method name
/// (fixes bypass 7b).
fn extract_apply_replicated_route_map(
    apply_body: &str,
) -> Result<BTreeMap<String, String>, String> {
    let Some(match_start) = apply_body.find("match (intent.method.as_str(), segments.as_slice())")
    else {
        return Err("apply_replicated main route match not found".to_owned());
    };
    let rest = apply_body.get(match_start..).unwrap_or_default();
    let Some(open_rel) = rest.find('{') else {
        return Err("apply_replicated match opening brace missing".to_owned());
    };
    let open_pos = match_start.saturating_add(open_rel);
    let Some(close_pos) = find_matching_delim(apply_body, open_pos, '{', '}') else {
        return Err("apply_replicated match closing brace missing".to_owned());
    };
    let inner = apply_body
        .get(open_pos.saturating_add(1)..close_pos)
        .unwrap_or_default();

    let mut route_map = BTreeMap::new();
    for arm in split_match_arms(inner) {
        let Some((pat, rhs)) = split_arrow(&arm) else {
            continue;
        };
        let pat_trimmed = pat.trim();
        if pat_trimmed == "_" {
            continue;
        }
        if !(pat_trimmed.starts_with('(') && pat_trimmed.ends_with(')')) {
            continue;
        }
        let tup = pat_trimmed
            .get(1..pat_trimmed.len().saturating_sub(1))
            .unwrap_or_default();
        let parts = split_top_level(tup, ',');
        let [method_pat, slice_pat] = parts.as_slice() else {
            continue;
        };
        let methods = extract_quoted_alternatives(method_pat);
        let paths = expand_slice_pattern(slice_pat)?;

        if rhs.trim_start().starts_with("match *action") {
            let sub_arms = parse_match_arms(&rhs);
            for method in &methods {
                for (segs, _) in &paths {
                    for (sub_pat, sub_rhs) in &sub_arms {
                        for action_lit in extract_quoted_alternatives(sub_pat) {
                            let concrete: Vec<String> = segs
                                .iter()
                                .map(|s| {
                                    if s == "{action}" {
                                        action_lit.clone()
                                    } else {
                                        s.clone()
                                    }
                                })
                                .collect();
                            let norm = normalize_route_pattern(&format!(
                                "{method} /v1/{}",
                                concrete.join("/")
                            ));
                            if let Some(handler) = extract_all_self_calls(sub_rhs).first() {
                                route_map.insert(norm, handler.clone());
                            }
                        }
                    }
                }
            }
        } else if let Some(handler) = extract_all_self_calls(&rhs).first() {
            for method in &methods {
                for (segs, _) in &paths {
                    let norm = normalize_route_pattern(&format!("{method} /v1/{}", segs.join("/")));
                    route_map.insert(norm, handler.clone());
                }
            }
        }
    }
    Ok(route_map)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MutatingRoutePolicy {
    /// Durable control-plane mutation replicated through Raft + `CommitAuthority`.
    Replicated,
    /// Non-replicated live external action (Herdr/Slurm/placement/scale/cairn-fs),
    /// strictly fenced by `require_leader_fence()`.
    LeaderFencedExternal,
    /// Non-mutating `POST` (dry-run plan, read-only validation, stateless JWT sign).
    ReadOnlyOrStateless,
}

fn classified_non_replicated_routes() -> BTreeMap<&'static str, MutatingRoutePolicy> {
    BTreeMap::from([
        (
            "POST /v1/attempts/{id}/prompt",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/attempts/{id}/interrupt",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/machines/{name}/windows/{pane}/capture",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/machines/{name}/windows/{pane}/send",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/machines/{name}/windows/{pane}/keys",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/machines/{name}/windows/{pane}/interrupt",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/placement/split",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/placement/move",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/placement/guest-move",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/compute/scale/apply",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/slurm/submit",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/slurm/jobs/{id}/cancel",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/slurm/cairn-dag/launch",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/cairn/create",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/cairn/artifact",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/cairn/depend",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/fleet/watchdog-probe",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/workload-identity/token",
            MutatingRoutePolicy::LeaderFencedExternal,
        ),
        (
            "POST /v1/placement/split/plan",
            MutatingRoutePolicy::ReadOnlyOrStateless,
        ),
        (
            "POST /v1/placement/move/plan",
            MutatingRoutePolicy::ReadOnlyOrStateless,
        ),
        (
            "POST /v1/placement/guest-move/plan",
            MutatingRoutePolicy::ReadOnlyOrStateless,
        ),
        (
            "POST /v1/remediate/plan",
            MutatingRoutePolicy::ReadOnlyOrStateless,
        ),
        (
            "POST /v1/compute/scale/plan",
            MutatingRoutePolicy::ReadOnlyOrStateless,
        ),
        (
            "POST /v1/cairn/validate",
            MutatingRoutePolicy::ReadOnlyOrStateless,
        ),
    ])
}

/// Specification of a leader-prepared replicated route: its exact leader-side
/// prepare helper, its single-node fallback handler, and its deterministic
/// `Service::apply_replicated` target.
#[derive(Clone, Copy, Debug)]
struct PreparedRouteSpec {
    prepare_fn: &'static str,
    single_node_fn: &'static str,
    apply_fn: &'static str,
}

/// Leader-prepared routes where the wrapper calls `prepare_*` / `precheck_*`
/// on the leader and `apply_replicated` calls the dedicated deterministic
/// apply method.
fn prepared_route_apply_targets() -> BTreeMap<&'static str, PreparedRouteSpec> {
    BTreeMap::from([
        (
            "POST /v1/claims",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_acquire",
                single_node_fn: "acquire",
                apply_fn: "apply_resolved_acquire",
            },
        ),
        (
            "POST /v1/claims/renew-session",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_renew_session",
                single_node_fn: "renew_session_claims",
                apply_fn: "apply_resolved_renew_session",
            },
        ),
        (
            "POST /v1/claims/release-session",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_release_session",
                single_node_fn: "release_session_claims",
                apply_fn: "apply_resolved_release_session",
            },
        ),
        (
            "POST /v1/claims/liveness",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_liveness",
                single_node_fn: "report_claims_liveness",
                apply_fn: "apply_resolved_liveness",
            },
        ),
        (
            "POST /v1/claims/{}/renew",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_renew",
                single_node_fn: "renew_claim",
                apply_fn: "apply_resolved_renew",
            },
        ),
        (
            "POST /v1/claims/{}/release",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_release",
                single_node_fn: "release",
                apply_fn: "apply_resolved_release",
            },
        ),
        (
            "POST /v1/claims/{}/widen",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_widen",
                single_node_fn: "widen",
                apply_fn: "apply_resolved_widen",
            },
        ),
        (
            "POST /v1/claims/{}/narrow",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_narrow",
                single_node_fn: "narrow",
                apply_fn: "apply_resolved_narrow",
            },
        ),
        (
            "POST /v1/claims/{}/touched",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_touched",
                single_node_fn: "touch_claim",
                apply_fn: "apply_resolved_touched",
            },
        ),
        (
            "POST /v1/tokens",
            PreparedRouteSpec {
                prepare_fn: "prepare_token_mint",
                single_node_fn: "create_token",
                apply_fn: "apply_minted_token_record",
            },
        ),
        (
            "POST /v1/cairn/promote",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_cairn_promote",
                single_node_fn: "cairn_promote",
                apply_fn: "apply_resolved_cairn_promote",
            },
        ),
        (
            "POST /v1/cairn/archive",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_cairn_archive",
                single_node_fn: "cairn_archive",
                apply_fn: "apply_resolved_cairn_archive",
            },
        ),
        (
            "POST /v1/projects/enroll",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_project_enroll",
                single_node_fn: "enroll_project",
                apply_fn: "apply_resolved_project_enroll",
            },
        ),
        (
            "POST /v1/projects/sync-cairns",
            PreparedRouteSpec {
                prepare_fn: "prepare_replicated_projects_sync_cairns",
                single_node_fn: "projects_sync_cairns",
                apply_fn: "apply_resolved_projects_sync_cairns",
            },
        ),
        (
            "POST /v1/hc/connections/register",
            PreparedRouteSpec {
                prepare_fn: "precheck_hc_connection_register",
                single_node_fn: "register_hc_connection",
                apply_fn: "register_hc_connection_replicated",
            },
        ),
        (
            "POST /v1/hc/connections/remove",
            PreparedRouteSpec {
                prepare_fn: "precheck_hc_connection_remove",
                single_node_fn: "remove_hc_connection",
                apply_fn: "remove_hc_connection_replicated",
            },
        ),
        (
            "POST /v1/config/reload",
            PreparedRouteSpec {
                prepare_fn: "prepare_reload_config",
                single_node_fn: "reload_config",
                apply_fn: "apply_reload_config_authorized",
            },
        ),
    ])
}

type EndpointFnIndex = BTreeMap<String, Vec<(String, String)>>;

const FORBIDDEN_DURABLE_WRITES: &[&str] = &[
    "self.store.open_coordinator(",
    ".fleet_claim(",
    ".admit(",
    ".cancel(",
    ".cancel_work(",
    ".upsert_api_token(",
    ".revoke_api_token",
    ".fleet_set_",
    ".fleet_pause",
    ".fleet_resume",
    ".fleet_step_finalizer",
    ".fleet_bind",
    ".fleet_observe(",
    ".fleet_swarm_",
    "self.merge_train.apply",
    "self.controls.mutate",
    "self.projects.enroll",
    "self.projects.remove",
    "self.hc_connections.register",
    "self.hc_connections.remove",
];

/// Collect every function body across `src/service/endpoints/`, keyed by
/// function name -> `Vec<(rel_file_path, body)>` so ambiguous duplicate names
/// across modules cannot silently overwrite each other.
fn collect_all_endpoint_fn_bodies() -> Result<EndpointFnIndex, String> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.join("src/service/endpoints");
    let mut stack = vec![root];
    let mut out: EndpointFnIndex = BTreeMap::new();
    while let Some(dir) = stack.pop() {
        let entries =
            std::fs::read_dir(&dir).map_err(|err| format!("read_dir {}: {err}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|err| format!("dir entry: {err}"))?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
                let rel = path
                    .strip_prefix(&manifest_dir)
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                let src = std::fs::read_to_string(&path)
                    .map_err(|err| format!("read {}: {err}", path.display()))?;
                for (name, body) in extract_fn_bodies(&src) {
                    out.entry(name).or_default().push((rel.clone(), body));
                }
            }
        }
    }
    Ok(out)
}

fn check_no_self_aliasing(
    route: &str,
    handler_name: &str,
    clean_body: &str,
    violations: &mut Vec<String>,
) {
    for forbidden in ["Self::", "Service::"] {
        if clean_body.contains(forbidden) {
            violations.push(format!(
                "{route}: wrapper `{handler_name}` uses disallowed receiver bypass `{forbidden}`"
            ));
        }
    }
    for pattern in ["= self", "= &self"] {
        let mut from = 0usize;
        while let Some(rel) = clean_body.get(from..).and_then(|s| s.find(pattern)) {
            let end = from.saturating_add(rel).saturating_add(pattern.len());
            let next_ch = clean_body.get(end..).and_then(|s| s.chars().next());
            let is_method_or_field = matches!(next_ch, Some('.'))
                || next_ch.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            if !is_method_or_field {
                violations.push(format!(
                    "{route}: wrapper `{handler_name}` aliases `self` via `{pattern}`"
                ));
                break;
            }
            from = end;
        }
    }
}

fn audit_no_durable_writes(
    context: &str,
    fn_name: &str,
    all_endpoint_fns: &EndpointFnIndex,
    violations: &mut Vec<String>,
) {
    let Some(defs) = all_endpoint_fns.get(fn_name) else {
        violations.push(format!(
            "{context}: function `{fn_name}` not found in endpoints"
        ));
        return;
    };
    if defs.len() != 1 {
        let files: Vec<&str> = defs.iter().map(|(f, _)| f.as_str()).collect();
        violations.push(format!(
            "{context}: function `{fn_name}` is ambiguously defined in multiple endpoint files: {files:?}"
        ));
        return;
    }
    if let Some((rel, fn_body)) = defs.first() {
        let clean_body = strip_comments_and_strings(fn_body);
        for forbidden in FORBIDDEN_DURABLE_WRITES {
            if clean_body.contains(forbidden) {
                violations.push(format!(
                    "{context}: `{fn_name}` ({rel}) touches durable write `{forbidden}`"
                ));
            }
        }
    }
}

/// Expand `replicated_dispatch!(<kind> { ... });` invocations in `replicated.rs`
/// into their synthetic wrapper bodies so static authority scanning audits every
/// macro-generated handler with the same rigor as explicit `fn` definitions.
fn expand_replicated_dispatch_macros(
    src: &str,
    out: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let clean = strip_comments(src);
    let needle = "replicated_dispatch!(";
    let mut search_from = 0usize;
    while let Some(rel) = clean.get(search_from..).and_then(|s| s.find(needle)) {
        let paren_pos = search_from
            .saturating_add(rel)
            .saturating_add(needle.len().saturating_sub(1));
        let Some(close_paren) = find_matching_delim(&clean, paren_pos, '(', ')') else {
            return Err("unmatched `replicated_dispatch!(` in mux/replicated.rs".to_owned());
        };
        let inner = clean
            .get(paren_pos.saturating_add(1)..close_paren)
            .unwrap_or_default()
            .trim();
        let Some(brace_pos) = inner.find('{') else {
            search_from = close_paren.saturating_add(1);
            continue;
        };
        let Some(brace_end) = find_matching_delim(inner, brace_pos, '{', '}') else {
            return Err("unmatched `{` inside `replicated_dispatch!`".to_owned());
        };
        let kind = inner.get(..brace_pos).unwrap_or_default().trim();
        let entries = inner
            .get(brace_pos.saturating_add(1)..brace_end)
            .unwrap_or_default();
        if kind == "prepared_principal_body" {
            let tokens: Vec<String> = split_top_level(entries, ',')
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            let mut idx = 0usize;
            while idx < tokens.len() {
                let Some(first) = tokens.get(idx) else {
                    break;
                };
                let Some((lhs, prepare)) = first.split_once("=>") else {
                    return Err(format!(
                        "malformed prepared_principal_body entry `{first}` in replicated_dispatch!"
                    ));
                };
                let Some(apply) = tokens.get(idx.saturating_add(1)) else {
                    return Err(format!(
                        "missing apply target for `{first}` in prepared_principal_body"
                    ));
                };
                let fn_name = lhs.trim();
                let prepare = prepare.trim();
                let apply = apply.trim();
                out.insert(
                    fn_name.to_owned(),
                    format!(
                        "self.admit_replicated_prepared(c, || self.{prepare}(c), || self.{apply}(c))"
                    ),
                );
                idx = idx.saturating_add(2);
            }
            search_from = close_paren.saturating_add(1);
            continue;
        }
        for item in split_top_level(entries, ',') {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some((lhs, rhs)) = trimmed.split_once("=>") else {
                continue;
            };
            let fn_name = lhs.trim();
            let rhs = rhs.trim();
            let body = match kind {
                "machine_body"
                | "machine_id_body"
                | "principal_body"
                | "principal_id_body"
                | "replicated_pane_body" => {
                    format!("self.admit_replicated(c, |_| self.{rhs}(c));")
                }
                "fenced_principal_body" | "fenced_window_now" => {
                    format!("self.require_leader_fence()?; self.{rhs}(c)")
                }
                "fenced_placement" => {
                    let method = rhs.split('(').next().unwrap_or(rhs).trim();
                    format!("self.require_leader_fence()?; self.{method}(c)")
                }
                other => {
                    return Err(format!(
                        "unrecognized replicated_dispatch! arm `{other}` in mux/replicated.rs"
                    ));
                }
            };
            out.insert(fn_name.to_owned(), body);
        }
        search_from = close_paren.saturating_add(1);
    }
    Ok(())
}

#[test]
fn every_mutating_v1_route_is_replicated_or_explicitly_fenced() -> Result<(), String> {
    let (mutating_routes, mut violations) = expand_dispatch_v1_mutating_routes()?;
    assert!(
        mutating_routes.len() >= 60,
        "expected >= 60 mutating routes in dispatch_v1, found {}",
        mutating_routes.len()
    );

    // Cross-check against canonical FLEET_RPC_REGISTRY across ALL HTTP methods.
    let normalized_dispatch: BTreeSet<String> = mutating_routes
        .keys()
        .map(|route| normalize_route_pattern(route))
        .collect();
    for spec in kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY {
        let method = spec.method.as_str();
        if matches!(method, "GET" | "HEAD" | "OPTIONS") {
            continue;
        }
        if spec.path.starts_with("/v1/triggers/") {
            continue;
        }
        let norm = normalize_route_pattern(&format!("{method} {}", spec.path));
        if !normalized_dispatch.contains(&norm) {
            violations.push(format!(
                "FLEET_RPC_REGISTRY mutating route `{method} {}` missing from dispatch_v1 scan",
                spec.path
            ));
        }
    }

    let replicated_src = read_src("src/service/endpoints/core/mux/replicated.rs")?;
    let mut replicated_fns = extract_fn_bodies(&replicated_src);
    expand_replicated_dispatch_macros(&replicated_src, &mut replicated_fns)?;
    let apply_body = replicated_fns
        .get("apply_replicated")
        .ok_or_else(|| "apply_replicated missing from replicated.rs".to_owned())?;
    let apply_route_map = extract_apply_replicated_route_map(apply_body)?;
    let prepared_targets = prepared_route_apply_targets();
    let all_endpoint_fns = collect_all_endpoint_fn_bodies()?;

    let non_replicated = classified_non_replicated_routes();
    let mut replicated_count = 0usize;

    for (route, handler) in &mutating_routes {
        let norm_route = normalize_route_pattern(route);
        let policy = non_replicated
            .get(route.as_str())
            .copied()
            .unwrap_or(MutatingRoutePolicy::Replicated);
        match policy {
            MutatingRoutePolicy::Replicated => {
                replicated_count = replicated_count.saturating_add(1);
                let Some(handler_name) = handler.as_deref() else {
                    violations.push(format!("{route}: missing handler method"));
                    continue;
                };
                let Some(fn_body) = replicated_fns.get(handler_name) else {
                    violations.push(format!(
                        "{route}: handler `{handler_name}` is not defined in mux/replicated.rs"
                    ));
                    continue;
                };
                let clean_body = strip_comments_and_strings(fn_body);
                let uses_raft = clean_body.contains("self.admit_replicated(")
                    || clean_body.contains("self.admit_replicated_prepared(")
                    || (clean_body.contains("cluster.verify_leader()")
                        && clean_body.contains("cluster.commit("));
                if !uses_raft {
                    violations.push(format!(
                        "{route}: handler `{handler_name}` does not route through CommitAuthority/Raft"
                    ));
                    continue;
                }
                // Replicated wrappers must never touch local stores directly or
                // alias `self` / invoke `Self::` / `Service::` bypasses.
                check_no_self_aliasing(route, handler_name, &clean_body, &mut violations);
                for forbidden in [
                    "self.open(",
                    "self.store.",
                    "self.merge_train.",
                    "self.controls.",
                    "self.projects.",
                    "self.hc_connections.",
                ] {
                    if clean_body.contains(forbidden) {
                        violations.push(format!(
                            "{route}: replicated wrapper `{handler_name}` directly accesses `{forbidden}`"
                        ));
                    }
                }
                // Verify EXACT route-to-apply mapping in Service::apply_replicated
                // AND audit all wrapper calls (including prepared routes!).
                let Some(apply_handler) = apply_route_map.get(&norm_route) else {
                    violations.push(format!(
                        "{route}: missing exact route arm `{norm_route}` in Service::apply_replicated"
                    ));
                    continue;
                };
                let wrapper_calls: Vec<String> = extract_all_self_calls(fn_body)
                    .into_iter()
                    .filter(|name| {
                        !matches!(
                            name.as_str(),
                            "admit_replicated"
                                | "admit_replicated_prepared"
                                | "cluster"
                                | "stamped_intent"
                        )
                    })
                    .collect();
                if let Some(spec) = prepared_targets.get(norm_route.as_str()) {
                    if apply_handler != spec.apply_fn {
                        violations.push(format!(
                            "{route}: apply_replicated calls `{apply_handler}`, expected `{}`",
                            spec.apply_fn
                        ));
                    }
                    let expected_calls: BTreeSet<&str> =
                        BTreeSet::from([spec.prepare_fn, spec.single_node_fn]);
                    let actual_calls: BTreeSet<&str> =
                        wrapper_calls.iter().map(String::as_str).collect();
                    if actual_calls != expected_calls {
                        violations.push(format!(
                            "{route}: prepared wrapper `{handler_name}` calls {wrapper_calls:?}, expected exact set {expected_calls:?}"
                        ));
                    }
                    audit_no_durable_writes(
                        &format!("{route} (prepare)"),
                        spec.prepare_fn,
                        &all_endpoint_fns,
                        &mut violations,
                    );
                } else if wrapper_calls != vec![apply_handler.clone()] {
                    violations.push(format!(
                        "{route}: wrapper `{handler_name}` calls {wrapper_calls:?} but apply_replicated arm `{norm_route}` calls `{apply_handler}`"
                    ));
                }
            }
            MutatingRoutePolicy::LeaderFencedExternal => {
                let Some(handler_name) = handler.as_deref() else {
                    violations.push(format!("{route}: missing leader-fenced handler"));
                    continue;
                };
                let Some(fn_body) = replicated_fns.get(handler_name) else {
                    violations.push(format!(
                        "{route}: leader-fenced handler `{handler_name}` not in mux/replicated.rs"
                    ));
                    continue;
                };
                let clean_body = strip_comments_and_strings(fn_body);
                check_no_self_aliasing(route, handler_name, &clean_body, &mut violations);
                if !clean_body.contains("self.require_leader_fence()?") {
                    violations.push(format!(
                        "{route}: handler `{handler_name}` must call self.require_leader_fence()?"
                    ));
                }
                if apply_route_map.contains_key(&norm_route) {
                    violations.push(format!(
                        "{route}: LeaderFencedExternal route must not also have an arm in apply_replicated"
                    ));
                }
            }
            MutatingRoutePolicy::ReadOnlyOrStateless => {
                let Some(handler_name) = handler.as_deref() else {
                    violations.push(format!("{route}: missing read-only handler"));
                    continue;
                };
                audit_no_durable_writes(
                    &format!("{route} (ReadOnlyOrStateless)"),
                    handler_name,
                    &all_endpoint_fns,
                    &mut violations,
                );
            }
        }
    }

    // Ensure no stale entries remain in the non-replicated classification table.
    for route in non_replicated.keys() {
        if !mutating_routes.contains_key(*route) {
            violations.push(format!(
                "classified non-replicated route `{route}` no longer exists in dispatch_v1"
            ));
        }
    }

    // Ensure CI trigger ingress enforces require_leader_fence() BEFORE any
    // trigger dispatch or handler call in `dispatch_trigger_ingress`.
    let triggers_src = read_src("src/service/endpoints/core/mux/triggers.rs")?;
    let trigger_fns = extract_fn_bodies(&triggers_src);
    let trigger_dispatch = trigger_fns
        .get("dispatch_trigger_ingress")
        .ok_or_else(|| "dispatch_trigger_ingress missing from triggers.rs".to_owned())?;
    let clean_triggers = strip_comments_and_strings(trigger_dispatch);
    match clean_triggers.find("self.require_leader_fence()") {
        None => {
            violations
                .push("POST /v1/triggers/* must enforce self.require_leader_fence()".to_owned());
        }
        Some(fence_pos) => {
            for dispatch_anchor in [
                "match *route",
                "self.trigger_webhook",
                "self.trigger_force",
                "self.trigger_parent_result",
                "self.authorize_trigger",
            ] {
                if let Some(pos) = clean_triggers.find(dispatch_anchor)
                    && pos < fence_pos
                {
                    violations.push(format!(
                        "dispatch_trigger_ingress invokes `{dispatch_anchor}` before `self.require_leader_fence()`"
                    ));
                }
            }
        }
    }

    assert!(
        replicated_count >= 50,
        "expected >= 50 replicated mutating routes, found {replicated_count}"
    );
    assert!(
        violations.is_empty(),
        "mutating route Raft/authority coverage violations:\n{}",
        violations.join("\n")
    );
    Ok(())
}
