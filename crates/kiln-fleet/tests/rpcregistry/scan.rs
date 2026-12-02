fn split_top_level(input: &str, delimiter: char) -> Vec<String> {
    let mut parts = Vec::with_capacity(input.len().saturating_add(1));
    let mut current = String::new();
    let mut is_in_quotes = false;
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;

    for ch in input.chars() {
        match ch {
            '"' => {
                is_in_quotes = !is_in_quotes;
                current.push(ch);
            }
            '(' if !is_in_quotes => {
                paren_depth = paren_depth.saturating_add(1);
                current.push(ch);
            }
            ')' if !is_in_quotes => {
                paren_depth = paren_depth.saturating_sub(1);
                current.push(ch);
            }
            '[' if !is_in_quotes => {
                bracket_depth = bracket_depth.saturating_add(1);
                current.push(ch);
            }
            ']' if !is_in_quotes => {
                bracket_depth = bracket_depth.saturating_sub(1);
                current.push(ch);
            }
            c if c == delimiter && !is_in_quotes && paren_depth == 0 && bracket_depth == 0 => {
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
    let mut out = Vec::with_capacity(pattern.len() / 2 + 1);
    let mut current = String::new();
    let mut is_in_quotes = false;
    for ch in pattern.chars() {
        if ch == '"' {
            if is_in_quotes {
                out.push(current.clone());
                current.clear();
            }
            is_in_quotes = !is_in_quotes;
        } else if is_in_quotes {
            current.push(ch);
        }
    }
    out
}

fn expand_route_pattern(
    method_pat: &str,
    slice_body: &str,
) -> Result<Vec<crate::fixture::NormalizedRoute>, String> {
    let methods = extract_quoted_alternatives(method_pat);
    if methods.is_empty() {
        return Ok(Vec::new());
    }
    let raw_segments = split_top_level(slice_body, ',');
    if raw_segments.iter().any(|segment| segment == "..") {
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

fn strip_line_comments(block: &str) -> String {
    let mut cleaned = String::with_capacity(block.len());
    for line in block.lines() {
        if !line.trim_start().starts_with("//") {
            cleaned.push_str(line);
            cleaned.push('\n');
        }
    }
    cleaned
}

fn find_matching_paren(chars: &[char], start_idx: usize) -> Option<usize> {
    let mut depth: usize = 1;
    let mut is_in_tuple_quotes = false;
    for (offset, &inner) in chars.get(start_idx..)?.iter().enumerate() {
        if inner == '"' {
            is_in_tuple_quotes = !is_in_tuple_quotes;
            continue;
        }
        if is_in_tuple_quotes {
            continue;
        }
        if inner == '(' {
            depth = depth.saturating_add(1);
        } else if inner == ')' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(start_idx.saturating_add(offset));
            }
        }
    }
    None
}

fn try_extract_arm_routes(
    chars: &[char],
    start_idx: usize,
    close_idx: usize,
) -> Result<Vec<crate::fixture::NormalizedRoute>, String> {
    let Some(tuple_slice) = chars.get(start_idx..close_idx) else {
        return Ok(Vec::new());
    };
    let tuple_str: String = tuple_slice.iter().collect();
    let tuple_parts = split_top_level(&tuple_str, ',');
    let (Some(method_pat), Some(slice_pat)) = (tuple_parts.first(), tuple_parts.get(1)) else {
        return Ok(Vec::new());
    };
    let Some(inner_slice) = slice_pat
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
    else {
        return Ok(Vec::new());
    };
    let rest_after: String = chars
        .get(close_idx.saturating_add(1)..)
        .map_or_else(String::new, |tail| tail.iter().take(160).collect());
    let is_arm_pattern = rest_after
        .split('{')
        .next()
        .is_some_and(|prefix| prefix.contains("=>"));
    if !is_arm_pattern {
        return Ok(Vec::new());
    }
    expand_route_pattern(method_pat, inner_slice)
}

pub fn extract_match_arms(
    source: &str,
    start_marker: &str,
    stop_marker: &str,
) -> Result<std::collections::BTreeSet<crate::fixture::NormalizedRoute>, String> {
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
    let cleaned = strip_line_comments(block);
    let open_brace = cleaned
        .find('{')
        .ok_or_else(|| "missing opening brace for route match".to_owned())?;
    let body = cleaned
        .get(open_brace.saturating_add(1)..)
        .ok_or_else(|| "missing match body".to_owned())?;

    let mut routes = std::collections::BTreeSet::new();
    let chars: Vec<char> = body.chars().collect();
    let mut idx: usize = 0;
    let mut brace_depth: usize = 0;
    let mut is_in_quotes = false;

    for _ in 0..=chars.len() {
        let Some(&ch) = chars.get(idx) else {
            break;
        };
        if ch == '"' {
            is_in_quotes = !is_in_quotes;
            idx = idx.saturating_add(1);
            continue;
        }
        if !is_in_quotes {
            match ch {
                '{' => brace_depth = brace_depth.saturating_add(1),
                '}' => brace_depth = brace_depth.saturating_sub(1),
                '(' if brace_depth == 0 => {
                    let start_idx = idx.saturating_add(1);
                    if let Some(close_idx) = find_matching_paren(&chars, start_idx) {
                        for route in try_extract_arm_routes(&chars, start_idx, close_idx)? {
                            routes.insert(route);
                        }
                        idx = close_idx.saturating_add(1);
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

pub fn extract_api_routes()
-> Result<std::collections::BTreeSet<crate::fixture::NormalizedRoute>, String> {
    let source = crate::fixture::api_source()?;
    extract_match_arms(
        &source,
        "let outcome = match (method, segments.as_slice()) {",
        "\"fleet_method\"",
    )
}
