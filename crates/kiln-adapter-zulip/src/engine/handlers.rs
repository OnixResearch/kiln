//! Inbound command execution, claim fence lookup, and best-effort reply/reaction helpers.

impl<M, K> super::state::ZulipBridge<M, K>
where
    M: kiln_provider_api::messaging::MessagingPort,
    K: crate::gateway::KilnFleetTransport,
{
    pub(super) fn handle_inbound_message(
        &mut self,
        message: &kiln_provider_api::messaging::InboundMessage,
        summary: &mut super::state::ZulipStepSummary,
    ) {
        match crate::commands::route_inbound_message(message, &self.config) {
            crate::commands::CommandRouteDecision::IgnoreSelf => {
                summary.self_messages_ignored = summary.self_messages_ignored.saturating_add(1);
            }
            crate::commands::CommandRouteDecision::Denied {
                reply, reaction, ..
            } => {
                summary.commands_denied = summary.commands_denied.saturating_add(1);
                self.try_react(message, reaction);
                self.send_reply_best_effort(message, &reply);
            }
            crate::commands::CommandRouteDecision::Malformed {
                reply, reaction, ..
            } => {
                self.try_react(message, reaction);
                self.send_reply_best_effort(message, &reply);
            }
            crate::commands::CommandRouteDecision::Authorized { action, .. } => {
                summary.commands_executed = summary.commands_executed.saturating_add(1);
                self.execute_authorized_action(message, *action);
            }
            crate::commands::CommandRouteDecision::NotCommand => {
                self.try_handle_intake(message, summary);
            }
        }
    }

    pub(super) fn effective_max_message_bytes(&self) -> u32 {
        let cfg_max = self.config.limits.max_message_bytes;
        let cap_max = self.messaging.capabilities().max_message_bytes;
        if cap_max < usize::from(cfg_max) {
            let mut bounded: u32 = 0;
            for _ in 0..cap_max {
                bounded = bounded.saturating_add(1);
            }
            bounded
        } else {
            u32::from(cfg_max)
        }
    }

    fn execute_authorized_action(
        &mut self,
        message: &kiln_provider_api::messaging::InboundMessage,
        action: crate::commands::PlannedFleetAction,
    ) {
        self.try_react(message, crate::commands::CommandReaction::Acknowledged);
        let max_bytes = self.effective_max_message_bytes();

        let (is_succeeded, reply) = match action {
            crate::commands::PlannedFleetAction::DirectReply(text) => (
                true,
                crate::relay::bound_and_scrub_content(&text, max_bytes),
            ),
            crate::commands::PlannedFleetAction::HttpCall {
                method,
                path_and_query,
                body,
                command_kind,
            } => match self.kiln.call_json(method, &path_and_query, body.as_ref()) {
                Ok((status, resp_body)) => {
                    let is_ok = (200..=299).contains(&status);
                    let formatted = crate::commands::format_command_reply(
                        command_kind,
                        status,
                        &resp_body,
                        max_bytes,
                    );
                    (is_ok, formatted)
                }
                Err(err) => (
                    false,
                    crate::relay::bound_and_scrub_content(
                        &format!("**Kiln `{command_kind}` transport error**: {err}"),
                        max_bytes,
                    ),
                ),
            },
            crate::commands::PlannedFleetAction::ResolveAndReleaseClaim {
                claim_id,
                fence,
                note,
            } => self.execute_release_claim(&claim_id, fence, note.as_deref(), max_bytes),
        };

        self.send_reply_best_effort(message, &reply);
        let final_reaction = if is_succeeded {
            crate::commands::CommandReaction::Succeeded
        } else {
            crate::commands::CommandReaction::Failed
        };
        self.try_react(message, final_reaction);
    }

    fn execute_release_claim(
        &self,
        claim_id: &str,
        explicit_fence: Option<u64>,
        note: Option<&str>,
        max_bytes: u32,
    ) -> (bool, String) {
        let resolved_fence = match explicit_fence {
            Some(f) => f,
            None => match self.lookup_claim_fence(claim_id) {
                Ok(f) => f,
                Err(err) => {
                    return (
                        false,
                        crate::relay::bound_and_scrub_content(&err, max_bytes),
                    );
                }
            },
        };
        let mut body = serde_json::json!({ "fence": resolved_fence });
        if let Some(note_text) = note
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert("note".to_owned(), serde_json::json!(note_text));
        }
        let path = format!("/v1/claims/{claim_id}/release");
        match self.kiln.call_json("POST", &path, Some(&body)) {
            Ok((status, resp)) => (
                (200..=299).contains(&status),
                crate::commands::format_command_reply("release", status, &resp, max_bytes),
            ),
            Err(err) => (
                false,
                crate::relay::bound_and_scrub_content(
                    &format!("**Kiln `release` transport error**: {err}"),
                    max_bytes,
                ),
            ),
        }
    }

    fn lookup_claim_fence(&self, claim_id: &str) -> Result<u64, String> {
        let (status, body) = self.kiln.call_json("GET", "/v1/claims", None)?;
        if !(200..=299).contains(&status) {
            return Err(format!(
                "Cannot resolve fence for claim `{claim_id}` (GET /v1/claims returned HTTP {status})"
            ));
        }
        let claims = body
            .get("claims")
            .and_then(serde_json::Value::as_array)
            .or_else(|| body.as_array())
            .ok_or_else(|| "GET /v1/claims did not return a claims array".to_owned())?;
        for claim in claims {
            let is_matching_id = claim
                .get("id")
                .or_else(|| claim.get("claim_id"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| id == claim_id);
            if is_matching_id
                && let Some(fence) = claim.get("fence").and_then(serde_json::Value::as_u64)
            {
                return Ok(fence);
            }
        }
        Err(format!(
            "Claim `{claim_id}` not found in active claims; pass `--fence <n>` explicitly if known"
        ))
    }

    pub(super) fn try_react(
        &mut self,
        message: &kiln_provider_api::messaging::InboundMessage,
        reaction: crate::commands::CommandReaction,
    ) {
        if self.messaging.capabilities().supports_reactions
            && let Err(err) = self.messaging.react(&message.id, reaction.emoji_name())
        {
            eprintln!("kiln-zulip-bridge reaction error: {err:?}");
        }
    }

    pub(super) fn send_reply_best_effort(
        &mut self,
        original: &kiln_provider_api::messaging::InboundMessage,
        content: &str,
    ) {
        if let Err(err) = self.reply_to_message(original, content) {
            eprintln!("kiln-zulip-bridge reply error: {err:?}");
        }
    }

    fn reply_to_message(
        &mut self,
        original: &kiln_provider_api::messaging::InboundMessage,
        content: &str,
    ) -> kiln_provider_api::PortResult<()> {
        let caps = self.messaging.capabilities();
        let channel = match &original.channel {
            kiln_provider_api::messaging::ChannelRef::Channel { .. } => original.channel.clone(),
            kiln_provider_api::messaging::ChannelRef::Direct { .. } => {
                kiln_provider_api::messaging::ChannelRef::direct(vec![
                    original.sender_id.as_str().to_owned(),
                ])?
            }
        };
        let thread = if caps.supports_topics {
            original.thread.clone()
        } else {
            None
        };
        let outbound = kiln_provider_api::messaging::OutboundMessage::new(channel, thread, content);
        self.messaging.post(&outbound).map(|_receipt| ())
    }
}
