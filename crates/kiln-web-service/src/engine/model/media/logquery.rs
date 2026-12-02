use base64::Engine as _;

pub(crate) struct SearchRequest<'a> {
    pub(crate) id: &'a str,
    pub(crate) node: &'a str,
    pub(crate) stream: &'a str,
    pub(crate) cursor: u64,
    pub(crate) max: usize,
    pub(crate) query: &'a str,
}

impl crate::engine::Engine {
    pub(crate) fn captured_logs(
        &self,
        id: &str,
        node: &str,
        stream: &str,
        cursor: u64,
        max: usize,
    ) -> Result<crate::engine::ApiResponse, String> {
        let run = self.state.runs.get(id).ok_or("run missing")?;
        if super::logio::validate(run).is_err() {
            return crate::engine::api::error(503, "log_metadata_conflict");
        }
        let matching: Vec<_> = run
            .logs
            .iter()
            .filter(|chunk| chunk.node_id == node && chunk.stream == stream)
            .collect();
        let is_retained = !matching.is_empty();
        let end = match matching.last() {
            Some(chunk) => {
                let chunk_bytes = u64::try_from(chunk.bytes).map_err(|_| "log cursor overflow")?;
                chunk
                    .cursor
                    .checked_add(chunk_bytes)
                    .ok_or("log cursor overflow")?
            }
            None => 0,
        };
        if cursor > end {
            return crate::engine::api::error(400, "log_cursor_out_of_range");
        }
        let Some((bytes, is_truncated)) = self.read_captured_bytes(&matching, cursor, end, max)?
        else {
            return crate::engine::api::error(503, "log_content_conflict");
        };
        let read_u64 = u64::try_from(bytes.len()).map_err(|_| "log cursor overflow")?;
        let next = cursor.checked_add(read_u64).ok_or("log cursor overflow")?;
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "node_id": node,
                "stream": stream,
                "source": "worker-capture",
                "cursor": cursor,
                "next_cursor": next,
                "text": String::from_utf8_lossy(&bytes),
                "body_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
                "gap": false,
                "truncated": is_truncated || next < end,
                "retained": is_retained
            }),
        )
    }

    fn read_captured_bytes(
        &self,
        matching: &[&crate::engine::model::LogChunk],
        cursor: u64,
        end: u64,
        max: usize,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        let max_u64 = u64::try_from(max).map_err(|_| "log max exceeds bound")?;
        let capacity = usize::try_from(end.saturating_sub(cursor).min(max_u64))
            .map_err(|_| "log capacity invalid")?;
        let mut bytes = Vec::with_capacity(capacity);
        let mut is_truncated = false;
        let directory = self.profile.state_directory.join("logs");
        // Verify every retained chunk in this stream, including empty and non-returned chunks.
        for chunk in matching {
            let Ok(retained) = crate::engine::model::store::read_retained(
                &directory,
                &chunk.id,
                chunk.bytes,
                &chunk.blake3,
            ) else {
                return Ok(None);
            };
            is_truncated |= chunk.truncated;
            let chunk_len_u64 = u64::try_from(chunk.bytes).map_err(|_| "log chunk size invalid")?;
            let offset_u64 = cursor.saturating_sub(chunk.cursor).min(chunk_len_u64);
            let offset = usize::try_from(offset_u64).map_err(|_| "log offset invalid")?;
            bytes.extend(
                retained
                    .iter()
                    .skip(offset)
                    .take(max.saturating_sub(bytes.len()))
                    .copied(),
            );
        }
        Ok(Some((bytes, is_truncated)))
    }

    pub(super) fn retained_stream(
        &self,
        id: &str,
        node: &str,
        stream: &str,
    ) -> Result<(Vec<u8>, bool, bool), String> {
        let run = self.state.runs.get(id).ok_or("run missing")?;
        super::logio::validate(run)?;
        let matching: Vec<_> = run
            .logs
            .iter()
            .filter(|chunk| chunk.node_id == node && chunk.stream == stream)
            .collect();
        let size = matching
            .iter()
            .try_fold(0usize, |sum, chunk| sum.checked_add(chunk.bytes))
            .ok_or("log byte overflow")?;
        let mut bytes = Vec::with_capacity(size);
        let mut is_truncated = false;
        for chunk in &matching {
            bytes.extend(crate::engine::model::store::read_retained(
                &self.profile.state_directory.join("logs"),
                &chunk.id,
                chunk.bytes,
                &chunk.blake3,
            )?);
            is_truncated |= chunk.truncated;
        }
        Ok((bytes, !matching.is_empty(), is_truncated))
    }

    pub(crate) fn search_logs(
        &self,
        request: &SearchRequest<'_>,
    ) -> Result<crate::engine::ApiResponse, String> {
        let (bytes, is_retained, is_truncated) =
            match self.retained_stream(request.id, request.node, request.stream) {
                Ok(value) => value,
                Err(_) => return crate::engine::api::error(503, "log_content_conflict"),
            };
        let start = match usize::try_from(request.cursor) {
            Ok(value) if value <= bytes.len() => value,
            _ => return crate::engine::api::error(400, "log_cursor_out_of_range"),
        };
        let needle = request.query.as_bytes();
        let found = bytes
            .get(start..)
            .ok_or("retained log cursor invalid")?
            .windows(needle.len())
            .position(|window| window == needle)
            .map(|offset| start + offset);
        let Some(found) = found else {
            return crate::engine::api::json_response(
                200,
                serde_json::json!({
                    "node_id": request.node,
                    "stream": request.stream,
                    "source": "worker-capture",
                    "cursor": request.cursor,
                    "next_cursor": bytes.len(),
                    "text": "",
                    "matches": [],
                    "gap": false,
                    "truncated": is_truncated,
                    "retained": is_retained,
                    "searched_bytes": bytes.len().saturating_sub(start)
                }),
            );
        };
        let end = found.saturating_add(request.max).min(bytes.len());
        let window = bytes
            .get(found..end)
            .ok_or("retained log search range invalid")?;
        let matches: Vec<_> = window
            .windows(needle.len())
            .enumerate()
            .filter(|(_, slice)| *slice == needle)
            .take(100)
            .map(|(offset, _)| serde_json::json!({"cursor": found + offset, "bytes": needle.len()}))
            .collect();
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "node_id": request.node,
                "stream": request.stream,
                "source": "worker-capture",
                "cursor": found,
                "next_cursor": end,
                "text": String::from_utf8_lossy(window),
                "matches": matches,
                "gap": false,
                "truncated": is_truncated,
                "retained": is_retained,
                "searched_bytes": found - start + needle.len()
            }),
        )
    }
}
