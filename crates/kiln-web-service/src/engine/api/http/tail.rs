struct LogQuery<'a> {
    node: String,
    stream_name: &'a str,
    stream: kiln_core::workflow::WorkflowLogStream,
    cursor: u64,
    max: usize,
    raw_search: Option<&'a str>,
}

fn parse_log_query<'a>(
    params: &std::collections::BTreeMap<&str, &'a str>,
    max_log_read_bytes: usize,
) -> Result<Result<LogQuery<'a>, crate::engine::ApiResponse>, String> {
    if !(params.len() == 4 || params.len() == 5 && params.contains_key("q"))
        || params
            .keys()
            .any(|k| !matches!(*k, "node_id" | "stream" | "cursor" | "max_bytes" | "q"))
    {
        return Ok(Err(crate::engine::api::error(400, "log_query_invalid")?));
    }
    let (Some(node_id), Some(stream_name), Some(cursor_text), Some(maximum_text)) = (
        params.get("node_id"),
        params.get("stream"),
        params.get("cursor"),
        params.get("max_bytes"),
    ) else {
        return Ok(Err(crate::engine::api::error(400, "log_query_invalid")?));
    };
    let node = match crate::engine::api::decoded(node_id) {
        Ok(v) => v,
        Err(_) => return Ok(Err(crate::engine::api::error(400, "node_invalid")?)),
    };
    let stream = match *stream_name {
        "stdout" => kiln_core::workflow::WorkflowLogStream::Stdout,
        "stderr" => kiln_core::workflow::WorkflowLogStream::Stderr,
        "diagnostic" => kiln_core::workflow::WorkflowLogStream::Diagnostic,
        _ => return Ok(Err(crate::engine::api::error(400, "stream_invalid")?)),
    };
    let cursor = match cursor_text.parse::<u64>() {
        Ok(v) => v,
        Err(_) => return Ok(Err(crate::engine::api::error(400, "cursor_invalid")?)),
    };
    let max = match maximum_text.parse::<usize>() {
        Ok(v) if v > 0 && v <= max_log_read_bytes => v,
        _ => return Ok(Err(crate::engine::api::error(400, "log_bound")?)),
    };
    Ok(Ok(LogQuery {
        node,
        stream_name,
        stream,
        cursor,
        max,
        raw_search: params.get("q").copied(),
    }))
}

fn format_diagnostic_chunk(
    parsed: &LogQuery<'_>,
    request: &kiln_core::workflow::WorkflowLogReadRequest,
    chunk: &kiln_core::workflow::WorkflowLogChunk,
) -> Result<crate::engine::ApiResponse, String> {
    if chunk.bytes.len() > parsed.max
        || chunk.reference.node_id != request.node_id
        || chunk.reference.stream != parsed.stream
        || chunk.reference.bytes != chunk.bytes.len()
        || chunk.reference.cursor < parsed.cursor
    {
        return crate::engine::api::error(503, "log_identity_conflict");
    }
    let Ok(chunk_len) = u64::try_from(chunk.bytes.len()) else {
        return crate::engine::api::error(503, "log_cursor_overflow");
    };
    let Some(next) = chunk.reference.cursor.checked_add(chunk_len) else {
        return crate::engine::api::error(503, "log_cursor_overflow");
    };
    crate::engine::api::json_response(
        200,
        serde_json::json!({
            "node_id": parsed.node,
            "stream": parsed.stream_name,
            "source": "native-provider",
            "cursor": chunk.reference.cursor,
            "next_cursor": next,
            "text": String::from_utf8_lossy(&chunk.bytes),
            "body_base64": base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                &chunk.bytes,
            ),
            "gap": chunk.reference.gap_before,
            "truncated": chunk.reference.truncated,
            "retained": chunk.reference.retained,
        }),
    )
}

impl crate::engine::Engine {
    // r[impl kiln.web.worker]
    pub(super) fn logs(
        &mut self,
        id: &str,
        params: &std::collections::BTreeMap<&str, &str>,
    ) -> Result<crate::engine::ApiResponse, String> {
        let parsed = match parse_log_query(params, self.profile.bounds.max_log_read_bytes)? {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        };
        let run = self.state.runs.get(id).ok_or("run missing")?;
        if !run.plan.nodes.iter().any(|n| n.id.as_str() == parsed.node)
            || parsed.max > run.plan.bounds.max_log_read_bytes
        {
            return crate::engine::api::error(400, "log_node_or_bound");
        }
        if let Some(raw_q) = parsed.raw_search {
            let query_text = match crate::engine::api::decoded(raw_q) {
                Ok(v) if !v.is_empty() && v.len() <= 256 => v,
                _ => return crate::engine::api::error(400, "log_search_invalid"),
            };
            if parsed.stream == kiln_core::workflow::WorkflowLogStream::Diagnostic {
                return crate::engine::api::error(400, "diagnostic_search_unavailable");
            }
            if query_text.len() > parsed.max {
                return crate::engine::api::error(400, "log_search_bound");
            }
            return self.search_logs(&crate::engine::model::media::logquery::SearchRequest {
                id,
                node: &parsed.node,
                stream: parsed.stream_name,
                cursor: parsed.cursor,
                max: parsed.max,
                query: &query_text,
            });
        }
        if parsed.stream != kiln_core::workflow::WorkflowLogStream::Diagnostic {
            return self.captured_logs(
                id,
                &parsed.node,
                parsed.stream_name,
                parsed.cursor,
                parsed.max,
            );
        }
        self.read_diagnostic_log(id, &parsed)
    }

    fn read_diagnostic_log(
        &mut self,
        id: &str,
        parsed: &LogQuery<'_>,
    ) -> Result<crate::engine::ApiResponse, String> {
        let run = self.state.runs.get(id).ok_or("run missing")?;
        let Some(observation) = &run.observation else {
            return crate::engine::api::error(409, "execution_unavailable");
        };
        let project = run.project_id.clone();
        let request = kiln_core::workflow::WorkflowLogReadRequest {
            effect_id: run.plan.effect_id.clone(),
            execution: observation.execution.clone(),
            node_id: kiln_core::types::Alias::new(parsed.node.clone())
                .map_err(|_| "node alias invalid")?,
            stream: parsed.stream,
            cursor: parsed.cursor,
            max_bytes: parsed.max,
        };
        if !self.known.contains(id) {
            let port = self.ports.get_mut(&project).ok_or("project port missing")?;
            match port.recover_dispatch(&run.plan) {
                Ok(recovered) if recovered.execution == request.execution => {
                    self.known.insert(id.to_string());
                }
                _ => return crate::engine::api::error(503, "log_recovery_unavailable"),
            };
        }
        let chunk = match self
            .ports
            .get_mut(&project)
            .ok_or("project port missing")?
            .read_log(&request)
        {
            Ok(v) => v,
            Err(_) => return crate::engine::api::error(503, "log_unavailable"),
        };
        format_diagnostic_chunk(parsed, &request, &chunk)
    }
}
