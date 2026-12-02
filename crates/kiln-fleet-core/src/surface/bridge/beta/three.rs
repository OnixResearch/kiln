use alloc::string::ToString;

impl super::two::AcpServerMachine {
    /// List active ACP sessions (`session/list`).
    ///
    /// # Errors
    /// Rejects calls before `initialize`.
    pub fn list_sessions(
        &self,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, (i64, alloc::string::String)> {
        self.require_initialized()?;
        let cwd_filter = params.get("cwd").and_then(serde_json::Value::as_str);
        let sessions: alloc::vec::Vec<serde_json::Value> = self
            .sessions
            .values()
            .filter(|sess| cwd_filter.is_none_or(|wanted| sess.cwd == wanted))
            .map(|sess| {
                serde_json::json!({
                    "sessionId": sess.id,
                    "cwd": sess.cwd,
                    "title": alloc::format!(
                        "Kiln ACP ({}, {})",
                        sess.mode.as_str(),
                        sess.config.repository
                    ),
                })
            })
            .collect();
        Ok(serde_json::json!({ "sessions": sessions }))
    }

    /// Switch an active session's mode (`session/set_mode`).
    ///
    /// # Errors
    /// Rejects unknown sessions or unknown `modeId`.
    pub fn set_mode(
        &mut self,
        params: &serde_json::Value,
    ) -> Result<(alloc::string::String, super::super::AcpMode), (i64, alloc::string::String)> {
        self.require_initialized()?;
        let session_id = super::one::extract_session_id(params, "session/set_mode")?.to_string();
        let mode_raw = params
            .get("modeId")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                (
                    super::super::ACP_ERR_INVALID_PARAMS,
                    "session/set_mode requires string modeId".to_string(),
                )
            })?;
        let mode = super::super::AcpMode::parse(mode_raw).ok_or_else(|| {
            (
                super::super::ACP_ERR_INVALID_PARAMS,
                alloc::format!(
                    "unknown modeId `{mode_raw}` (expected fleet-ops, cairn-dag, swarm, or read-only)"
                ),
            )
        })?;
        let session = self.sessions.get_mut(&session_id).ok_or_else(|| {
            (
                super::super::ACP_ERR_RESOURCE_NOT_FOUND,
                alloc::format!("unknown sessionId `{session_id}`"),
            )
        })?;
        session.mode = mode;
        session.push_history(super::super::AcpSessionUpdate::CurrentModeUpdate {
            current_mode_id: mode,
        });
        Ok((session_id, mode))
    }

    /// Update one session configuration option (`session/set_config_option`).
    ///
    /// # Errors
    /// Rejects unknown sessions, unknown config keys, or invalid values.
    pub fn set_config_option(
        &mut self,
        params: &serde_json::Value,
    ) -> Result<(alloc::string::String, serde_json::Value), (i64, alloc::string::String)> {
        self.require_initialized()?;
        let session_id =
            super::one::extract_session_id(params, "session/set_config_option")?.to_string();
        let config_id = params
            .get("configId")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                (
                    super::super::ACP_ERR_INVALID_PARAMS,
                    "session/set_config_option requires string configId".to_string(),
                )
            })?;
        let value = params
            .get("value")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                (
                    super::super::ACP_ERR_INVALID_PARAMS,
                    "session/set_config_option requires string value".to_string(),
                )
            })?;
        let session = self.sessions.get_mut(&session_id).ok_or_else(|| {
            (
                super::super::ACP_ERR_RESOURCE_NOT_FOUND,
                alloc::format!("unknown sessionId `{session_id}`"),
            )
        })?;
        session
            .config
            .apply(config_id, value)
            .map_err(|msg| (super::super::ACP_ERR_INVALID_PARAMS, msg))?;
        let options = session.config.to_acp_options();
        session.push_history(super::super::AcpSessionUpdate::ConfigOptionUpdate {
            config_options: options.clone(),
        });
        Ok((session_id, serde_json::json!({ "configOptions": options })))
    }

    /// Mark a session as cancelled (`session/cancel` notification).
    pub fn cancel_session(&mut self, params: &serde_json::Value) -> bool {
        let Some(session_id) = params.get("sessionId").and_then(serde_json::Value::as_str) else {
            return false;
        };
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.cancelled = true;
            true
        } else {
            false
        }
    }

    /// Validate a `session/prompt` request and parse it into a deterministic [`super::four::AcpPromptAction`].
    ///
    /// # Errors
    /// Rejects pre-init calls, unknown sessions, empty/oversized prompts, or malformed blocks.
    pub fn prepare_prompt(
        &mut self,
        params: &serde_json::Value,
    ) -> Result<
        (
            alloc::string::String,
            alloc::string::String,
            super::four::AcpPromptAction,
        ),
        (i64, alloc::string::String),
    > {
        self.require_initialized()?;
        let session_id = super::one::extract_session_id(params, "session/prompt")?.to_string();
        let raw_blocks = params
            .get("prompt")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| {
                (
                    super::super::ACP_ERR_INVALID_PARAMS,
                    "session/prompt requires an array prompt".to_string(),
                )
            })?;
        if raw_blocks.is_empty() || raw_blocks.len() > super::super::MAX_ACP_PROMPT_BLOCKS {
            return Err((
                super::super::ACP_ERR_INVALID_PARAMS,
                alloc::format!(
                    "prompt must contain 1..={} content blocks",
                    super::super::MAX_ACP_PROMPT_BLOCKS
                ),
            ));
        }
        let combined = collect_prompt_text(raw_blocks)?;
        let session = self.sessions.get_mut(&session_id).ok_or_else(|| {
            (
                super::super::ACP_ERR_RESOURCE_NOT_FOUND,
                alloc::format!("unknown sessionId `{session_id}`"),
            )
        })?;
        session.cancelled = false;
        let action = super::four::parse_acp_prompt(&combined, &session.config);
        Ok((session_id, combined, action))
    }
}

fn collect_prompt_text(
    raw_blocks: &[serde_json::Value],
) -> Result<alloc::string::String, (i64, alloc::string::String)> {
    let mut text_parts = alloc::vec::Vec::with_capacity(raw_blocks.len());
    let mut total_bytes: usize = 0;
    for raw in raw_blocks {
        if text_parts.len() >= super::super::MAX_ACP_PROMPT_BLOCKS {
            return Err((
                super::super::ACP_ERR_INVALID_PARAMS,
                alloc::format!(
                    "prompt must contain 1..={} content blocks",
                    super::super::MAX_ACP_PROMPT_BLOCKS
                ),
            ));
        }
        let block: super::super::AcpContentBlock =
            serde_json::from_value(raw.clone()).map_err(|err| {
                (
                    super::super::ACP_ERR_INVALID_PARAMS,
                    alloc::format!("invalid prompt content block: {err}"),
                )
            })?;
        if let Some(piece) = extract_block_text(block, &mut total_bytes)? {
            text_parts.push(piece);
        }
    }
    Ok(text_parts.join("\n").trim().to_string())
}

fn extract_block_text(
    block: super::super::AcpContentBlock,
    total_bytes: &mut usize,
) -> Result<Option<alloc::string::String>, (i64, alloc::string::String)> {
    match block {
        super::super::AcpContentBlock::Text { text } => {
            *total_bytes = total_bytes.saturating_add(text.len());
            if *total_bytes > super::super::MAX_ACP_PROMPT_TEXT_BYTES {
                return Err((
                    super::super::ACP_ERR_INVALID_PARAMS,
                    alloc::format!(
                        "prompt text exceeds {} byte limit",
                        super::super::MAX_ACP_PROMPT_TEXT_BYTES
                    ),
                ));
            }
            Ok(Some(text))
        }
        super::super::AcpContentBlock::ResourceLink { uri, .. } => {
            Ok(Some(alloc::format!("[resource:{uri}]")))
        }
        super::super::AcpContentBlock::Resource { resource } => {
            let Some(text) = resource.get("text").and_then(serde_json::Value::as_str) else {
                return Ok(None);
            };
            *total_bytes = total_bytes.saturating_add(text.len());
            if *total_bytes > super::super::MAX_ACP_PROMPT_TEXT_BYTES {
                return Err((
                    super::super::ACP_ERR_INVALID_PARAMS,
                    alloc::format!(
                        "prompt text exceeds {} byte limit",
                        super::super::MAX_ACP_PROMPT_TEXT_BYTES
                    ),
                ));
            }
            Ok(Some(text.to_string()))
        }
        super::super::AcpContentBlock::Image { .. }
        | super::super::AcpContentBlock::Audio { .. } => Ok(None),
    }
}
