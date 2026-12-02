impl crate::engine::Engine {
    pub(crate) fn download_logs(
        &self,
        id: &str,
        params: &std::collections::BTreeMap<&str, &str>,
    ) -> Result<crate::engine::ApiResponse, String> {
        let (node, stream) = match parse_download_params(params) {
            Ok(parsed) => parsed,
            Err(code) => return crate::engine::api::error(400, code),
        };
        let run = self.state.runs.get(id).ok_or("run missing")?;
        if !run.plan.nodes.iter().any(|item| item.id.as_str() == node) {
            return crate::engine::api::error(400, "node_invalid");
        }
        let (bytes, is_retained, is_truncated) = match self.retained_stream(id, &node, stream) {
            Ok(value) => value,
            Err(_) => return crate::engine::api::error(503, "log_content_conflict"),
        };
        let filename = download_filename(id, &node, stream, is_truncated);
        if let Some(metadata) = params.get("metadata") {
            if *metadata != "true" {
                return crate::engine::api::error(400, "log_query_invalid");
            }
            return crate::engine::api::json_response(
                200,
                serde_json::json!({
                    "retained": is_retained,
                    "truncated": is_truncated,
                    "bytes": bytes.len(),
                    "blake3": blake3::hash(&bytes).to_hex().as_str(),
                    "filename": filename,
                    "download_path": format!("/api/runs/{id}/logs/download?node_id={}&stream={stream}", url_component(&node))
                }),
            );
        }
        if !is_retained {
            return crate::engine::api::error(404, "log_stream_not_retained");
        }
        Ok(crate::engine::ApiResponse {
            status: 200,
            content_type: "application/octet-stream",
            body: bytes,
            download_name: Some(filename),
            headers: Vec::new(),
        })
    }
}

fn parse_download_params<'a>(
    params: &std::collections::BTreeMap<&str, &'a str>,
) -> Result<(String, &'a str), &'static str> {
    if params
        .keys()
        .any(|key| !matches!(*key, "node_id" | "stream" | "metadata"))
        || !(2..=3).contains(&params.len())
    {
        return Err("log_query_invalid");
    }
    let node = match params
        .get("node_id")
        .map(|value| crate::engine::api::decoded(value))
    {
        Some(Ok(value)) => value,
        _ => return Err("node_invalid"),
    };
    let stream = match params.get("stream") {
        Some(value) if matches!(*value, "stdout" | "stderr") => *value,
        _ => return Err("stream_invalid"),
    };
    Ok((node, stream))
}

fn download_filename(id: &str, node: &str, stream: &str, is_truncated: bool) -> String {
    let safe_node: String = node
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        .take(128)
        .collect();
    let suffix = if is_truncated {
        "-retained-truncated"
    } else {
        "-retained"
    };
    format!("{id}-{safe_node}-{stream}{suffix}.log")
}

fn hex_nibble(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'A' + (nibble - 10)),
        _ => '0',
    }
}

fn url_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len().saturating_mul(3));
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(hex_nibble(byte >> 4));
            encoded.push(hex_nibble(byte & 0x0F));
        }
    }
    encoded
}
