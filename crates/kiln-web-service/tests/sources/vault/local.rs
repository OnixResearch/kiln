struct AdmitSpy<A> {
    inner: A,
    admit_calls: usize,
}

impl<A: kiln_review_core::projection::authority::SourceAuthority>
    kiln_review_core::projection::authority::SourceAuthority for AdmitSpy<A>
{
    fn admit(
        &mut self,
        request: &kiln_review_core::projection::authority::SourceAuthorityRequest,
        profile: &kiln_impl_core::authority::AuthorityProfile,
        current: &kiln_review_core::projection::authority::SourceCurrentness,
        now_unix_s: u64,
    ) -> Result<
        kiln_review_core::projection::authority::SourceAuthorityDecision,
        kiln_review_core::projection::authority::SourceAuthorityDecision,
    > {
        self.admit_calls = self.admit_calls.saturating_add(1);
        self.inner.admit(request, profile, current, now_unix_s)
    }

    fn revalidate(
        &mut self,
        session: kiln_impl_core::authority::AuthoritySessionId,
        request: &kiln_review_core::projection::authority::SourceAuthorityRequest,
        current: &kiln_review_core::projection::authority::SourceCurrentness,
        now_unix_s: u64,
    ) -> Result<(), kiln_review_core::projection::authority::SourceAuthorityDecision> {
        self.inner.revalidate(session, request, current, now_unix_s)
    }

    fn close(&mut self, session: kiln_impl_core::authority::AuthoritySessionId) {
        self.inner.close(session);
    }

    fn effective_scope(
        &self,
        session: kiln_impl_core::authority::AuthoritySessionId,
    ) -> Option<&kiln_review_core::projection::authority::EffectiveSourceScope> {
        self.inner.effective_scope(session)
    }

    fn decisions(&self) -> &[kiln_review_core::projection::authority::SourceAuthorityDecision] {
        self.inner.decisions()
    }
}

struct OperatorHarness<'a> {
    browser: &'a kiln_web_service::sources::Browser,
    spy: AdmitSpy<kiln_review_core::projection::authority::LocalSourceAuthority>,
    repos: &'a [kiln_web_service::sources::RestrictedSourceRepo<'a>],
    handle_key: &'a kiln_review_core::projection::disclosure::HandleKey,
}

impl OperatorHarness<'_> {
    fn get(&mut self, target: &str) -> kiln_web_service::engine::ApiResponse {
        let local_profile = kiln_impl_core::authority::AuthorityProfile::LocalOperator {
            operator: "operator@host".into(),
        };
        let mut access = kiln_web_service::sources::RestrictedSourceAccess {
            authority: &mut self.spy,
            profile: kiln_web_service::worker::source_auth::RequestProfile::Static(&local_profile),
            repos: self.repos,
            handle_key: self.handle_key,
            now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
        };
        self.browser.restricted_response(
            "GET",
            target,
            &[],
            kiln_web_service::engine::Role::Viewer,
            &mut access,
        )
    }
}

pub fn check_local_authority_collapse(
    browser: &kiln_web_service::sources::Browser,
    adm: &kiln_review_core::projection::AdmittedRepository,
    repos: &[kiln_web_service::sources::RestrictedSourceRepo<'_>],
    handle_key: &kiln_review_core::projection::disclosure::HandleKey,
) -> crate::helpers::TestResult {
    let local_auth = kiln_review_core::projection::authority::LocalSourceAuthority::new(
        "operator@host",
        kiln_review_core::projection::authority::LocalSourceGrant {
            repositories: std::collections::BTreeSet::from([adm.identity().clone()]),
            operations: std::collections::BTreeSet::from([
                kiln_review_core::projection::authority::SourceViewOperation::Discover,
                kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
            ]),
        },
    )
    .map_err(|error| format!("{error:?}"))?;
    let mut harness = OperatorHarness {
        browser,
        spy: AdmitSpy {
            inner: local_auth,
            admit_calls: 0,
        },
        repos,
        handle_key,
    };
    let local_tree = harness.get("/api/sources/kiln/tree?path=src");
    assert_eq!(local_tree.status, 200);
    assert!(
        harness.spy.admit_calls <= 3,
        "expected LocalSourceAuthority subtree collapse (<= 3 admit calls), got {}",
        harness.spy.admit_calls
    );
    let tree_json = crate::helpers::value(&local_tree)?;
    let f69 = crate::guard::session::view_entry(&tree_json, "/view/entries", "src/f69.rs")?;
    assert_eq!(
        f69.get("readable").and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let handle = crate::guard::session::view_handle(&tree_json, "src/f69.rs")?;
    let local_file = harness.get(&format!("/api/sources/kiln/file?handle={handle}"));
    assert_eq!(local_file.status, 200);
    assert_eq!(
        crate::helpers::value(&local_file)?
            .get("text")
            .and_then(serde_json::Value::as_str),
        Some("pub const F69: usize = 69;\n")
    );
    Ok(())
}
