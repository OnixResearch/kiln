struct RevalidateSpy<A> {
    inner: A,
    revalid_calls: usize,
    should_deny_revalidate: bool,
}

impl<A: kiln_review_core::projection::authority::SourceAuthority>
    kiln_review_core::projection::authority::SourceAuthority for RevalidateSpy<A>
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
        self.inner.admit(request, profile, current, now_unix_s)
    }

    fn revalidate(
        &mut self,
        session: kiln_impl_core::authority::AuthoritySessionId,
        request: &kiln_review_core::projection::authority::SourceAuthorityRequest,
        current: &kiln_review_core::projection::authority::SourceCurrentness,
        now_unix_s: u64,
    ) -> Result<(), kiln_review_core::projection::authority::SourceAuthorityDecision> {
        self.revalid_calls = self.revalid_calls.saturating_add(1);
        if self.should_deny_revalidate {
            return Err(
                kiln_review_core::projection::authority::SourceAuthorityDecision::deny(
                    request,
                    kiln_review_core::projection::authority::SourceDenialReason::Revoked,
                ),
            );
        }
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

struct SpyHarness<'a> {
    browser: &'a kiln_web_service::sources::Browser,
    spy: RevalidateSpy<kiln_adapter_basalt::BasaltSourceAuthority>,
    signer: kiln_adapter_basalt::SourceSigner,
    repos: &'a [kiln_web_service::sources::RestrictedSourceRepo<'a>],
}

impl SpyHarness<'_> {
    fn get(&mut self, target: &str) -> kiln_web_service::engine::ApiResponse {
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
        let handle_key = kiln_review_core::projection::disclosure::HandleKey::from_bytes([0x42; 32]);
        let mut access = kiln_web_service::sources::RestrictedSourceAccess {
            authority: &mut self.spy,
            profile: kiln_web_service::worker::source_auth::RequestProfile::Signer(&sign),
            repos: self.repos,
            handle_key: &handle_key,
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

fn check_spy_diff_and_inventory(
    browser: &kiln_web_service::sources::Browser,
    fixture: &kiln_adapter_basalt::test_support::SourceFixture,
    repos_full: &[kiln_web_service::sources::RestrictedSourceRepo<'_>],
) -> crate::helpers::TestResult {
    let mut harness = SpyHarness {
        browser,
        spy: RevalidateSpy {
            inner: fixture.authority(),
            revalid_calls: 0,
            should_deny_revalidate: false,
        },
        signer: fixture.signer(),
        repos: repos_full,
    };
    let diff_ok = harness.get("/api/sources/kiln/diff");
    assert_eq!(diff_ok.status, 200);
    let inv_ok = harness.get("/api/sources");
    assert_eq!(inv_ok.status, 200);
    assert_eq!(
        crate::helpers::value(&inv_ok)?
            .get("sources")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    assert!(
        harness.spy.revalid_calls >= 2,
        "expected revalidate on inventory"
    );

    harness.spy.should_deny_revalidate = true;
    let inv_denied = harness.get("/api/sources");
    assert_eq!(inv_denied.status, 200);
    assert_eq!(
        crate::helpers::value(&inv_denied)?
            .get("sources")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(0)
    );
    Ok(())
}

fn check_denied_diff_defs(
    browser: &kiln_web_service::sources::Browser,
    fixture: &kiln_adapter_basalt::test_support::SourceFixture,
    base: &kiln_web_service::sources::RestrictedSourceRepo<'_>,
) -> crate::helpers::TestResult {
    let def_partial = crate::guard::setup::admit_def(
        "partial",
        &["src/**"],
        &[],
        crate::guard::setup::default_mounts(),
    )?;
    let def_excluded = crate::guard::setup::admit_def(
        "excluded",
        &["**"],
        &["README.md"],
        crate::guard::setup::default_mounts(),
    )?;
    let handle_key = kiln_review_core::projection::disclosure::HandleKey::from_bytes([0x42; 32]);
    for bad_def in [&def_partial, &def_excluded] {
        let repos = [kiln_web_service::sources::RestrictedSourceRepo {
            policy_id: base.policy_id,
            admitted: base.admitted,
            definition: bad_def,
            facts: base.facts,
            current: base.current,
        }];
        let mut session = crate::guard::session::SignedClient::from_fixture(
            browser,
            fixture,
            &repos,
            &handle_key,
        );
        crate::guard::session::assert_unavailable(
            &session.get("/api/sources/kiln/diff"),
            "denied diff",
        )?;
    }
    Ok(())
}

#[test]
fn restricted_diff_enforces_full_ceiling_and_empty_excludes_and_inventory_revalidates()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let (_repo_a, _, second_a) = crate::helpers::git_fixture(&root.path().join("a"))?;
    let browser = crate::helpers::restricted_browser(vec![crate::helpers::policy(
        "kiln",
        "git",
        &root.path().join("a/work"),
    )])?;
    let adm = crate::guard::setup::enroll("kiln", &root.path().join("a/work"))?;
    let def_full = crate::guard::setup::admit_def(
        "full",
        &["**"],
        &[],
        crate::guard::setup::default_mounts(),
    )?;
    let facts = crate::guard::setup::make_facts(
        &adm,
        second_a,
        b"t-diff",
        &[("src/main.rs", b"fn main() { println!(); }\n")],
    )?;
    let cur = crate::guard::setup::make_currentness(facts.exact_revision.clone(), None);
    let fixture = crate::guard::setup::direct_fixture(
        adm.identity(),
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![
                kiln_review_core::projection::authority::SourceViewOperation::Discover,
                kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
                kiln_review_core::projection::authority::SourceViewOperation::ReadHistory,
            ],
        )],
    );
    let base_repo = kiln_web_service::sources::RestrictedSourceRepo {
        policy_id: "kiln",
        admitted: &adm,
        definition: &def_full,
        facts: &facts,
        current: &cur,
    };
    check_denied_diff_defs(&browser, &fixture, &base_repo)?;
    let repos_full = [base_repo];
    check_spy_diff_and_inventory(&browser, &fixture, &repos_full)
}
