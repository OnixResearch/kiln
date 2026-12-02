//! End-to-end integration test suite for `kiln-adapter-zulip` and `kiln-zulip-bridge`.

mod binary;
mod caps;
mod errors;
mod harness;
mod loops;
mod ops;

pub(crate) fn write_temp_secret(
    dir: &tempfile::TempDir,
    name: &str,
    contents: &str,
) -> std::path::PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, contents).unwrap_or_else(|_| unreachable!());
    path
}

pub(crate) fn build_local_config(
    site_url: &str,
    key_file: std::path::PathBuf,
) -> kiln_adapter_zulip::ZulipAdapterConfig {
    kiln_adapter_zulip::ZulipAdapterConfig {
        schema: kiln_adapter_zulip::ZULIP_CONFIG_SCHEMA.to_owned(),
        enabled: true,
        site_url: site_url.to_owned(),
        allow_insecure_local_http: true,
        bot_email: "kiln-bot@onix.dev".to_owned(),
        api_key_file: key_file,
        streams: kiln_adapter_zulip::StreamRoutingConfig {
            claims_stream: "kiln-claims".to_owned(),
            announce_stream: "kiln-announce".to_owned(),
            general_stream: "kiln-general".to_owned(),
            swarms_stream: "kiln-swarms".to_owned(),
            merge_train_stream: "kiln-merge-train".to_owned(),
            intake_stream: "kiln-intake".to_owned(),
        },
        topics: kiln_adapter_zulip::TopicFormattingConfig {
            max_topic_bytes: 60,
            announce_topic: "fleet".to_owned(),
            default_intake_repo: None,
        },
        allowed_senders: std::collections::BTreeSet::from(["alice@onix.dev".to_owned()]),
        admin_senders: std::collections::BTreeSet::from(["britton@onix.dev".to_owned()]),
        command_prefix: "/kiln".to_owned(),
        mention_trigger: "@kiln".to_owned(),
        limits: kiln_adapter_zulip::LimitsConfig {
            max_message_bytes: 10_000,
            max_event_batch: 100,
            max_response_bytes: 2 * 1024 * 1024,
            request_timeout_ms: 5_000,
            long_poll_timeout_ms: 5_000,
            watch_wait_ms: 500,
            dedup_capacity: 2_048,
        },
        retry: kiln_adapter_zulip::RetryPolicyConfig {
            max_retries: 2,
            base_backoff_ms: 15,
            max_backoff_ms: 100,
            respect_retry_after: true,
        },
    }
}

pub(crate) fn decode_form_pairs(body: &str) -> std::collections::BTreeMap<String, String> {
    url::form_urlencoded::parse(body.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

#[derive(Clone, Debug)]
pub(crate) struct StubKilnFleet;

impl kiln_adapter_zulip::KilnFleetTransport for StubKilnFleet {
    fn call_json(
        &self,
        method: &str,
        path_and_query: &str,
        _body: Option<&serde_json::Value>,
    ) -> Result<(u16, serde_json::Value), String> {
        match (method, path_and_query) {
            ("GET", "/v1/health") => Ok((200, serde_json::json!({ "ok": true, "version": "v1" }))),
            ("POST", "/v1/work/admit") => Ok((
                201,
                serde_json::json!({ "work_id": "work-inmem-1", "outcome": "admitted" }),
            )),
            _ => Ok((404, serde_json::json!({ "error": "not found" }))),
        }
    }

    fn watch_since(
        &self,
        since_rv: u64,
        _wait_ms: u64,
    ) -> Result<kiln_adapter_zulip::WatchPollOutcome, String> {
        Ok(kiln_adapter_zulip::WatchPollOutcome::Events {
            head_rv: since_rv,
            events: Vec::new(),
        })
    }
}
