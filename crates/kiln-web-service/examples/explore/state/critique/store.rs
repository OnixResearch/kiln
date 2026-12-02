//! Code review workspace initialization and command writer helper.

pub(crate) struct Writer<'a> {
    pub(crate) workspace: &'a kiln_web_service::code_review::Workspace,
    pub(crate) ci: &'a [kiln_core::change_review::CiFact],
    pub(crate) sequence: u64,
    pub(crate) time: i64,
}

pub(crate) struct CreateSpec<'a> {
    pub(crate) commit: &'a str,
    pub(crate) target: &'a str,
    pub(crate) title: &'a str,
    pub(crate) is_wip: bool,
    pub(crate) actor: &'a str,
}

impl Writer<'_> {
    pub(crate) fn command(
        &mut self,
        change: Option<&serde_json::Value>,
        action: serde_json::Value,
        actor: &str,
    ) -> crate::app::Result<serde_json::Value> {
        self.sequence += 1;
        let command = serde_json::json!({
            "request_id": format!("example-review-{}", self.sequence),
            "change_id": change.and_then(|value| value.get("id")),
            "expected_version": change.and_then(|value| value.get("version")),
            "action": action
        });
        let response = self.workspace.response(
            "POST",
            "/api/code-review/commands",
            &serde_json::to_vec(&command)?,
            kiln_web_service::code_review::RequestContext {
                role: kiln_web_service::engine::Role::Operator,
                principal: actor,
                now_ms: self.time,
                ci: self.ci,
            },
        );
        self.time += 1;
        crate::app::accepted(response)
            .map_err(|error| format!("Review seed operation {}: {error}", self.sequence).into())
    }

    pub(crate) fn change(
        &mut self,
        change: &serde_json::Value,
        action: serde_json::Value,
        actor: &str,
    ) -> crate::app::Result<serde_json::Value> {
        let result = self.command(Some(change), action, actor)?;
        let id = crate::state::critique::text(&result, "/change/id")?;
        let detail = crate::app::accepted(self.workspace.response(
            "GET",
            &format!("/api/code-review/changes/{id}"),
            &[],
            kiln_web_service::code_review::RequestContext {
                role: kiln_web_service::engine::Role::Operator,
                principal: actor,
                now_ms: self.time,
                ci: self.ci,
            },
        ))?;
        Ok(detail
            .get("change")
            .ok_or("Review detail omitted its change")?
            .clone())
    }

    pub(crate) fn create(
        &mut self,
        spec: &CreateSpec<'_>,
    ) -> crate::app::Result<serde_json::Value> {
        let action = serde_json::json!({
            "type": "create",
            "commit": spec.commit,
            "target_ref": spec.target,
            "title": spec.title,
            "description": "Synthetic exploration change over disposable local source. CI observations are simulated and grant no production acceptance authority.",
            "wip": spec.is_wip,
            "authorship": {"kind": "human"}
        });
        Ok(self
            .command(None, action, spec.actor)?
            .get("change")
            .ok_or("Review change absent")?
            .clone())
    }
}

fn build_policy() -> kiln_core::change_review::Policy {
    kiln_core::change_review::Policy {
        id: "synthetic-exact-ci-policy".into(),
        eligible_reviewers: std::collections::BTreeSet::from([
            crate::app::ACTOR.into(),
            crate::state::critique::PEER_PRINCIPAL.into(),
        ]),
        submitters: std::collections::BTreeSet::from([
            crate::app::ACTOR.into(),
            crate::state::critique::PEER_PRINCIPAL.into(),
        ]),
        minimum_approvals: 1,
        require_ci: true,
        ownership: kiln_core::change_review::OwnershipPolicy {
            teams: std::collections::BTreeMap::new(),
            rules: Vec::new(),
            classes: Vec::new(),
            dependents: std::collections::BTreeMap::new(),
        },
        optional_ci: Vec::new(),
        agent_votes: kiln_core::change_review::AgentVotes::Advisory,
        required_checks: Vec::new(),
    }
}

pub(crate) fn open_workspace(
    root: &std::path::Path,
    passed_rev: &str,
) -> crate::app::Result<(kiln_web_service::code_review::Workspace, git2::Oid)> {
    let repository_path = root.join("ci-source");
    let repository = git2::Repository::open(&repository_path)?;
    let success = repository.find_commit(git2::Oid::from_str(passed_rev)?)?;
    let base = success.parent_id(0)?;
    repository.reference(
        crate::state::critique::TARGET_REF,
        base,
        false,
        "Synthetic review target",
    )?;
    repository.reference(
        crate::state::critique::RELEASE_REF,
        base,
        false,
        "Synthetic release target",
    )?;
    let repository_id = kiln_codec::identity_from_bytes(
        repository_path
            .canonicalize()?
            .to_str()
            .ok_or("Repository path encoding")?
            .as_bytes(),
    )?
    .as_str()
    .to_owned();
    let policy = build_policy();
    let profile: kiln_web_service::code_review::Profile = serde_json::from_value(
        serde_json::json!({
            "schema": "kiln.code-review-profile.v1",
            "database": root.join("review.sqlite"),
            "project": "checks",
            "provider": {
                "repository_id": repository_id,
                "repository_path": repository_path,
                "target_refs": [crate::state::critique::TARGET_REF, crate::state::critique::RELEASE_REF],
                "capabilities": ["inspect", "compare", "register", "submit", "rebase", "revert", "cherry_pick", "apply_suggestions", "build_integration", "speculative_integration"]
            },
            "policy": policy,
            "read_principals": [crate::app::ACTOR, crate::state::critique::PEER_PRINCIPAL],
            "write_principals": [crate::app::ACTOR, crate::state::critique::PEER_PRINCIPAL],
            "signature_name": "Synthetic review service",
            "signature_email": "review@examples.invalid",
            "queue": {"schema": "kiln.review-queue.v1", "max_entries": 100, "max_candidate_builds": 16}
        }),
    )?;
    Ok((
        kiln_web_service::code_review::Workspace::new(Some(profile))?,
        base,
    ))
}

pub(crate) fn seed_merged(
    writer: &mut Writer<'_>,
    passed_rev: &str,
) -> crate::app::Result<serde_json::Value> {
    let target = crate::state::critique::TARGET_REF;
    let peer = crate::state::critique::PEER_PRINCIPAL;
    let actor = crate::app::ACTOR;
    let merged = writer.create(&CreateSpec {
        commit: passed_rev,
        target,
        title: "Retain exact source identities",
        is_wip: false,
        actor,
    })?;
    let merged = writer.change(
        &merged,
        serde_json::json!({"type": "set_reviewer", "principal": peer, "role": "reviewer"}),
        actor,
    )?;
    let merged = writer.change(
        &merged,
        serde_json::json!({"type": "vote", "value": "approve"}),
        peer,
    )?;
    let merged = writer.change(
        &merged,
        serde_json::json!({"type": "prepare_submit"}),
        actor,
    )?;
    let candidate = crate::state::critique::text(&merged, "/candidate/id")?.to_owned();
    writer.change(
        &merged,
        serde_json::json!({"type": "submit", "candidate_id": candidate}),
        actor,
    )
}

pub(crate) fn seed_queued(
    writer: &mut Writer<'_>,
    passed_rev: &str,
    base: git2::Oid,
) -> crate::app::Result<serde_json::Value> {
    let peer = crate::state::critique::PEER_PRINCIPAL;
    let actor = crate::app::ACTOR;
    let queued = writer.create(&CreateSpec {
        commit: passed_rev,
        target: crate::state::critique::RELEASE_REF,
        title: "Queued local backport of exact identity handling",
        is_wip: false,
        actor: peer,
    })?;
    let queued = writer.change(
        &queued,
        serde_json::json!({"type": "set_reviewer", "principal": actor, "role": "reviewer"}),
        peer,
    )?;
    let queued = writer.change(
        &queued,
        serde_json::json!({"type": "vote", "value": "approve"}),
        actor,
    )?;
    writer.change(
        &queued,
        serde_json::json!({"type": "enqueue", "expected_target": base.to_string()}),
        actor,
    )
}
