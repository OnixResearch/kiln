//! Bounded incremental run log paging and standard-stream output.

use base64::Engine as _;
use std::io::Write as _;

struct LogCursorState<'a> {
    run_id: &'a str,
    cursors: std::collections::BTreeMap<(String, &'static str), u64>,
    transferred: u64,
    pages: usize,
    deadline_ms: u64,
}

impl super::transport::Client {
    pub(super) fn logs(&self, id: &str, should_follow: bool) -> Result<i32, String> {
        let mut state = LogCursorState {
            run_id: id,
            cursors: std::collections::BTreeMap::new(),
            transferred: 0,
            pages: 0,
            deadline_ms: self.watch_deadline_ms(),
        };
        loop {
            let run = self.run(id)?;
            let terminal =
                super::transport::outcome_exit(super::transport::text(&run, "outcome")?)?;
            if super::transport::text(&run, "phase")? != "queued" {
                self.read_run_nodes(&run, &mut state)?;
            }
            if !should_follow {
                return Ok(0);
            }
            if let Some(code) = terminal {
                return Ok(code);
            }
            self.pause(state.deadline_ms)?;
        }
    }

    fn read_run_nodes(
        &self,
        run: &serde_json::Value,
        state: &mut LogCursorState<'_>,
    ) -> Result<(), String> {
        let nodes = run
            .get("nodes")
            .and_then(serde_json::Value::as_array)
            .ok_or("developer run nodes invalid")?;
        let max_from_response = u64::try_from(self.profile.maximum_response_bytes / 8)
            .map_err(|_| "developer log response bound too small")?;
        let max_chunk = run
            .pointer("/log_bounds/maximum_chunk_bytes")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(4096)
            .min(65_536)
            .min(max_from_response);
        if max_chunk == 0 {
            return Err("developer log response bound too small".into());
        }
        for node in nodes {
            let node_id = super::transport::text(node, "id")?;
            if !crate::profile::identifier(node_id) {
                return Err("developer log node invalid".into());
            }
            for channel in ["stdout", "stderr"] {
                self.drain_node_output(node_id, channel, max_chunk, state)?;
            }
        }
        Ok(())
    }

    fn drain_node_output(
        &self,
        node_id: &str,
        channel: &'static str,
        max_chunk: u64,
        state: &mut LogCursorState<'_>,
    ) -> Result<(), String> {
        let run_id = state.run_id;
        let cursor = state
            .cursors
            .entry((node_id.to_owned(), channel))
            .or_insert(0);
        loop {
            state.pages += 1;
            if state.pages > super::MAX_LOG_PAGES || self.clock.mono_ms() >= state.deadline_ms {
                return Err("developer log traversal bound exceeded".into());
            }
            let path = format!(
                "/api/runs/{run_id}/logs?node_id={node_id}&stream={channel}&cursor={cursor}&max_bytes={max_chunk}"
            );
            let page = self.request(reqwest::Method::GET, &path, None)?;
            let next = super::transport::number(&page, "next_cursor")?;
            if page.get("gap").and_then(serde_json::Value::as_bool) != Some(false)
                || super::transport::number(&page, "cursor")? != *cursor
                || next < *cursor
                || next - *cursor > max_chunk
            {
                return Err("developer log cursor gap or invalid page".into());
            }
            let content = base64::engine::general_purpose::STANDARD
                .decode(super::transport::text(&page, "body_base64")?)
                .map_err(|_| "developer log encoding invalid")?;
            let decoded_len =
                u64::try_from(content.len()).map_err(|_| "developer log byte count mismatch")?;
            if decoded_len != next - *cursor {
                return Err("developer log byte count mismatch".into());
            }
            state.transferred = state
                .transferred
                .checked_add(next - *cursor)
                .ok_or("developer log byte bound")?;
            if state.transferred > super::MAX_LOG_BYTES {
                return Err("developer log byte bound".into());
            }
            if next == *cursor {
                if !content.is_empty()
                    || page.get("truncated").and_then(serde_json::Value::as_bool) == Some(true)
                {
                    return Err("developer logs unavailable or truncated".into());
                }
                return Ok(());
            }
            write_output_bytes(channel, &content)?;
            *cursor = next;
        }
    }
}

fn write_output_bytes(channel: &str, content: &[u8]) -> Result<(), String> {
    if channel == "stdout" {
        let mut output = std::io::stdout().lock();
        output
            .write_all(content)
            .and_then(|()| output.flush())
            .map_err(|_| "developer log output failed".into())
    } else {
        let mut output = std::io::stderr().lock();
        output
            .write_all(content)
            .and_then(|()| output.flush())
            .map_err(|_| "developer log output failed".into())
    }
}
