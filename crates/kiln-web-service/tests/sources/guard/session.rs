pub fn make_u64_signer(
    fixture: &kiln_adapter_basalt::test_support::SourceFixture,
) -> crate::helpers::TestResult<kiln_adapter_basalt::SourceSigner> {
    let nonce_counter = std::cell::Cell::new(0_u64);
    let holder = kiln_adapter_basalt::SourceHolderKey::new(
        kiln_adapter_basalt::test_support::seed(
            kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        ),
        fixture.token.clone(),
    )
    .map_err(|error| error.to_string())?;
    kiln_adapter_basalt::SourceSigner::new(
        &fixture.config(),
        holder,
        fixture.max_delegation_depth,
        Box::new(move || {
            let next = nonce_counter.get().checked_add(1)?;
            nonce_counter.set(next);
            let mut bytes = [0_u8; 32];
            if let Some(head) = bytes.get_mut(..8) {
                head.copy_from_slice(&next.to_le_bytes());
            }
            Some(bytes)
        }),
    )
    .map_err(|error| error.to_string().into())
}

pub struct SignedClient<'a> {
    browser: &'a kiln_web_service::sources::Browser,
    authority: kiln_adapter_basalt::BasaltSourceAuthority,
    signer: kiln_adapter_basalt::SourceSigner,
    repos: &'a [kiln_web_service::sources::RestrictedSourceRepo<'a>],
    handle_key: &'a kiln_review_core::projection::disclosure::HandleKey,
}

impl<'a> SignedClient<'a> {
    pub fn from_fixture(
        browser: &'a kiln_web_service::sources::Browser,
        fixture: &kiln_adapter_basalt::test_support::SourceFixture,
        repos: &'a [kiln_web_service::sources::RestrictedSourceRepo<'a>],
        handle_key: &'a kiln_review_core::projection::disclosure::HandleKey,
    ) -> Self {
        Self {
            browser,
            authority: fixture.authority(),
            signer: fixture.signer(),
            repos,
            handle_key,
        }
    }

    pub fn with_u64_signer(
        browser: &'a kiln_web_service::sources::Browser,
        fixture: &kiln_adapter_basalt::test_support::SourceFixture,
        repos: &'a [kiln_web_service::sources::RestrictedSourceRepo<'a>],
        handle_key: &'a kiln_review_core::projection::disclosure::HandleKey,
    ) -> crate::helpers::TestResult<Self> {
        Ok(Self {
            browser,
            authority: fixture.authority(),
            signer: make_u64_signer(fixture)?,
            repos,
            handle_key,
        })
    }

    pub fn call(
        &mut self,
        target: &str,
        role: kiln_web_service::engine::Role,
        now_unix_s: u64,
    ) -> kiln_web_service::engine::ApiResponse {
        let signer = &self.signer;
        let sign = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| -> Result<
            kiln_impl_core::authority::AuthorityProfile,
            String,
        > {
            signer
                .sign(req)
                .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
                .map_err(|error| error.message)
        };
        let mut access = kiln_web_service::sources::RestrictedSourceAccess {
            authority: &mut self.authority,
            profile: kiln_web_service::worker::source_auth::RequestProfile::Signer(&sign),
            repos: self.repos,
            handle_key: self.handle_key,
            now_unix_s,
        };
        self.browser
            .restricted_response("GET", target, &[], role, &mut access)
    }

    pub fn get(&mut self, target: &str) -> kiln_web_service::engine::ApiResponse {
        self.call(
            target,
            kiln_web_service::engine::Role::Viewer,
            kiln_adapter_basalt::test_support::VERIFY_AT_S,
        )
    }
}

pub fn assert_unavailable(
    response: &kiln_web_service::engine::ApiResponse,
    context: &str,
) -> crate::helpers::TestResult {
    assert_eq!(response.status, 404, "{context}");
    assert_eq!(
        crate::helpers::value(response)?,
        serde_json::json!({"error": "unavailable"}),
        "{context}"
    );
    Ok(())
}

pub fn entry_paths(json: &serde_json::Value) -> crate::helpers::TestResult<Vec<&str>> {
    let entries = json
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing entries array")?;
    Ok(entries
        .iter()
        .filter_map(|entry| entry.get("path").and_then(serde_json::Value::as_str))
        .collect())
}

pub fn view_entry<'a>(
    json: &'a serde_json::Value,
    pointer: &str,
    display_path: &str,
) -> crate::helpers::TestResult<&'a serde_json::Value> {
    let entries = json
        .pointer(pointer)
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| format!("missing entries at {pointer} in {json}"))?;
    Ok(entries
        .iter()
        .find(|entry| {
            entry
                .get("display_path")
                .and_then(serde_json::Value::as_str)
                == Some(display_path)
        })
        .ok_or_else(|| format!("missing display_path {display_path} in {json}"))?)
}

pub fn view_handle(
    json: &serde_json::Value,
    display_path: &str,
) -> crate::helpers::TestResult<String> {
    let entry = view_entry(json, "/view/entries", display_path)?;
    Ok(entry
        .get("handle")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("missing handle for {display_path} in {json}"))?
        .to_owned())
}
