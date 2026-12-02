//! Inbound work-intake projection and Kiln Fleet `/v1/work/admit` submission.

impl<M, K> super::state::ZulipBridge<M, K>
where
    M: kiln_provider_api::messaging::MessagingPort,
    K: crate::gateway::KilnFleetTransport,
{
    pub(super) fn try_handle_intake(
        &mut self,
        message: &kiln_provider_api::messaging::InboundMessage,
        summary: &mut super::state::ZulipStepSummary,
    ) {
        let max_bytes = self.effective_max_message_bytes();
        let projection = match crate::ingest::project_inbound_intake(message, &self.config) {
            Ok(Some(proj)) => proj,
            Ok(None) => return,
            Err(err) => {
                self.try_react(message, crate::commands::CommandReaction::Failed);
                let reply = crate::relay::bound_and_scrub_content(
                    &format!("**Kiln intake rejected**: {err}"),
                    max_bytes,
                );
                self.send_reply_best_effort(message, &reply);
                return;
            }
        };

        if !self.intake_dedup.admit(&projection) {
            summary.duplicates_skipped = summary.duplicates_skipped.saturating_add(1);
            return;
        }

        let payload = match serde_json::to_value(&projection.request) {
            Ok(val) => val,
            Err(err) => {
                self.send_reply_best_effort(
                    message,
                    &format!("**Kiln intake encode error**: {err}"),
                );
                return;
            }
        };

        self.submit_intake_payload(message, &projection, &payload, max_bytes, summary);
    }

    fn submit_intake_payload(
        &mut self,
        message: &kiln_provider_api::messaging::InboundMessage,
        projection: &crate::ingest::ZulipIntakeProjection,
        payload: &serde_json::Value,
        max_bytes: u32,
        summary: &mut super::state::ZulipStepSummary,
    ) {
        match self.kiln.call_json("POST", "/v1/work/admit", Some(payload)) {
            Ok((status, resp)) if (200..=299).contains(&status) => {
                summary.intakes_admitted = summary.intakes_admitted.saturating_add(1);
                let work_id = resp
                    .get("work_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("admitted");
                let outcome = resp
                    .get("outcome")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("admitted");
                let reply = crate::relay::bound_and_scrub_content(
                    &format!(
                        "**Kiln Work Intake** (`{outcome}`)\n- repo: `{}`\n- work_id: `{work_id}`\n- content_id: `{}`\n- ref: `{}:{}:{}`",
                        projection.request.repository.as_str(),
                        projection.content_id.as_str(),
                        projection.external_ref.provider_namespace.as_str(),
                        projection.external_ref.native_kind.as_str(),
                        projection.external_ref.native_id.as_str(),
                    ),
                    max_bytes,
                );
                self.send_reply_best_effort(message, &reply);
                self.try_react(message, crate::commands::CommandReaction::Succeeded);
            }
            Ok((status, resp)) => {
                let reply =
                    crate::commands::format_command_reply("intake", status, &resp, max_bytes);
                self.send_reply_best_effort(message, &reply);
                self.try_react(message, crate::commands::CommandReaction::Failed);
            }
            Err(err) => {
                let reply = crate::relay::bound_and_scrub_content(
                    &format!("**Kiln intake transport error**: {err}"),
                    max_bytes,
                );
                self.send_reply_best_effort(message, &reply);
                self.try_react(message, crate::commands::CommandReaction::Failed);
            }
        }
    }
}
