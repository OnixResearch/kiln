use base64::Engine;

struct StreamBatch<'a> {
    stream: &'a str,
    bytes: &'a [u8],
    is_truncated: bool,
    chunk_count: usize,
}

#[derive(Debug)]
pub struct ExecutionLogUpload<'a> {
    pub node_id: &'a str,
    pub stdout: &'a [u8],
    pub stderr: &'a [u8],
    pub is_stdout_truncated: bool,
    pub is_stderr_truncated: bool,
}

impl super::types::ServiceClient {
    pub fn upload_execution_logs(
        &self,
        bound: &super::types::ExecutionBinding,
        upload: &ExecutionLogUpload<'_>,
    ) -> Result<(), String> {
        super::verify::admit_execution_binding(bound, upload.node_id)?;
        let [stdout_count, stderr_count] = execution_log_chunks(
            &bound.log_bounds,
            upload.stdout,
            upload.stderr,
            upload.is_stdout_truncated,
            upload.is_stderr_truncated,
        )?;
        let current = self.execution_binding(&bound.binding.run_id)?;
        if &current != bound {
            return Err("worker attempt or execution became stale".into());
        }
        let execution = serde_json::to_value(&bound.execution)
            .map_err(|_| "worker execution encoding failed")?;
        for batch in [
            StreamBatch {
                stream: "stdout",
                bytes: upload.stdout,
                is_truncated: upload.is_stdout_truncated,
                chunk_count: stdout_count,
            },
            StreamBatch {
                stream: "stderr",
                bytes: upload.stderr,
                is_truncated: upload.is_stderr_truncated,
                chunk_count: stderr_count,
            },
        ] {
            self.upload_stream_batch(bound, &execution, upload.node_id, &batch)?;
        }
        Ok(())
    }

    fn upload_stream_batch(
        &self,
        bound: &super::types::ExecutionBinding,
        execution: &serde_json::Value,
        node_id: &str,
        batch: &StreamBatch<'_>,
    ) -> Result<(), String> {
        let chunk_max = bound.log_bounds.maximum_chunk_bytes;
        for index in 0..batch.chunk_count {
            let start = index
                .checked_mul(chunk_max)
                .ok_or("worker log cursor overflow")?;
            let end = start.saturating_add(chunk_max).min(batch.bytes.len());
            let slice = batch
                .bytes
                .get(start..end)
                .ok_or("worker log chunk invalid")?;
            let cursor = u64::try_from(start).map_err(|_| "worker log cursor overflow")?;
            let next_cursor = u64::try_from(end).map_err(|_| "worker log cursor overflow")?;
            let request = super::types::LogChunk {
                attempt_id: bound.plan.attempt_id.as_str(),
                execution,
                source_revision: bound.binding.source.exact_revision.native_id.as_str(),
                node_id,
                stream: batch.stream,
                cursor,
                body_base64: base64::engine::general_purpose::STANDARD.encode(slice),
                blake3: blake3::hash(slice).to_hex().to_string(),
                is_truncated: batch.is_truncated && index.saturating_add(1) == batch.chunk_count,
            };
            self.post_log_chunk(&bound.binding.run_id, &request, next_cursor)?;
        }
        Ok(())
    }

    pub(crate) fn upload_log_chunk(
        &self,
        target: &super::RunTarget<'_>,
        chunk: &crate::jobrunner::exec::pipe::Chunk,
        progress: &mut super::types::LogUploads,
    ) -> Result<(), String> {
        if is_redundant_empty_chunk(target.node_id, chunk, progress) {
            return Ok(());
        }
        progress.reserve(&target.binding.log_bounds, chunk.bytes.len())?;
        let current = self
            .lookup(target.profile, target.source)?
            .ok_or("worker active run missing")?;
        super::verify::exact_binding(target.binding, &current)?;
        if !current.nodes.iter().any(|node| node.id == target.node_id) {
            return Err("worker log node binding invalid".into());
        }
        if !progress.cursors.contains_key(target.node_id)
            && progress.cursors.len() >= current.nodes.len()
        {
            return Err("worker log node cursor bound exceeded".into());
        }
        let [stdout, stderr] = progress
            .cursors
            .entry(target.node_id.to_owned())
            .or_insert([None, None]);
        let cursor = match chunk.stream {
            crate::jobrunner::exec::pipe::Stream::Stdout => stdout,
            crate::jobrunner::exec::pipe::Stream::Stderr => stderr,
        };
        let current_cursor = cursor.unwrap_or(0);
        let delta = u64::try_from(chunk.bytes.len()).map_err(|_| "worker log cursor overflow")?;
        let next_cursor = current_cursor
            .checked_add(delta)
            .ok_or("worker log cursor overflow")?;
        let request = super::types::LogChunk {
            attempt_id: &target.binding.attempt_id,
            execution: &target.binding.execution,
            source_revision: &target.binding.source_revision,
            node_id: target.node_id,
            stream: chunk.stream.name(),
            cursor: current_cursor,
            body_base64: base64::engine::general_purpose::STANDARD.encode(&chunk.bytes),
            blake3: blake3::hash(&chunk.bytes).to_hex().to_string(),
            is_truncated: chunk.truncated,
        };
        self.post_log_chunk(&target.binding.id, &request, next_cursor)?;
        *cursor = Some(next_cursor);
        Ok(())
    }

    fn post_log_chunk(
        &self,
        run_id: &str,
        request: &super::types::LogChunk<'_>,
        expected_next_cursor: u64,
    ) -> Result<(), String> {
        let encoded = serde_json::to_vec(request).map_err(|_| "worker log encoding failed")?;
        let authorization = self.authorization_for(
            &format!("run:{run_id}"),
            crate::auth::capability::WorkerAbility::LogAppend,
        )?;
        let response = self
            .client
            .post(format!("{}/api/runs/{run_id}/logs", self.origin))
            .header(reqwest::header::AUTHORIZATION, authorization)
            .header(reqwest::header::ORIGIN, &self.origin)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(encoded)
            .send()
            .map_err(|_| "worker log upload failed")?;
        let parsed = self.response(response)?;
        if parsed
            .get("next_cursor")
            .and_then(serde_json::Value::as_u64)
            != Some(expected_next_cursor)
        {
            return Err("worker log upload cursor mismatch".into());
        }
        Ok(())
    }
}

fn is_redundant_empty_chunk(
    node_id: &str,
    chunk: &crate::jobrunner::exec::pipe::Chunk,
    progress: &super::types::LogUploads,
) -> bool {
    if !chunk.bytes.is_empty() || chunk.truncated {
        return false;
    }
    progress
        .cursors
        .get(node_id)
        .is_some_and(|[stdout, stderr]| match chunk.stream {
            crate::jobrunner::exec::pipe::Stream::Stdout => stdout.is_some(),
            crate::jobrunner::exec::pipe::Stream::Stderr => stderr.is_some(),
        })
}

pub(super) fn execution_log_chunks(
    bounds: &super::types::LogBounds,
    stdout: &[u8],
    stderr: &[u8],
    is_stdout_truncated: bool,
    is_stderr_truncated: bool,
) -> Result<[usize; 2], String> {
    if bounds.maximum_chunk_bytes == 0
        || bounds.maximum_total_bytes == 0
        || bounds.maximum_chunks == 0
        || bounds.maximum_chunk_bytes > bounds.maximum_total_bytes
    {
        return Err("worker log bounds invalid".into());
    }
    let total = stdout
        .len()
        .checked_add(stderr.len())
        .ok_or("worker log byte total overflow")?;
    // Empty streams need no reference unless they carry a truncation marker.
    // An absent chunk is not a claim that a stream or execution completed.
    let stdout_chunks = stdout
        .len()
        .div_ceil(bounds.maximum_chunk_bytes)
        .max(usize::from(is_stdout_truncated));
    let stderr_chunks = stderr
        .len()
        .div_ceil(bounds.maximum_chunk_bytes)
        .max(usize::from(is_stderr_truncated));
    if total > bounds.maximum_total_bytes
        || stdout_chunks
            .checked_add(stderr_chunks)
            .is_none_or(|count| count > bounds.maximum_chunks)
    {
        return Err("worker captured logs exceed run bounds".into());
    }
    Ok([stdout_chunks, stderr_chunks])
}
