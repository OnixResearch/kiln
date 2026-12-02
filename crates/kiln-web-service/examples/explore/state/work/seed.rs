//! Work COB store initialization and synthetic record creation.

use std::os::unix::fs::PermissionsExt;

struct Writer<'a> {
    workspace: &'a kiln_web_service::work::Workspace,
    facts: &'a kiln_web_service::work::ci::CiFacts,
    time: i64,
    sequence: u64,
}

impl Writer<'_> {
    fn command(
        &mut self,
        record: Option<&serde_json::Value>,
        action: serde_json::Value,
        actor: &str,
    ) -> crate::app::Result<serde_json::Value> {
        self.sequence += 1;
        let payload = serde_json::json!({
            "request_id": format!("example-work-{}", self.sequence),
            "object_id": record.and_then(|v| v.get("id")),
            "expected_head": record.and_then(|v| v.get("head")),
            "action": action
        });
        let response = self.workspace.response_with_ci(
            "POST",
            "/api/work/commands",
            &serde_json::to_vec(&payload)?,
            kiln_web_service::engine::Role::Operator,
            actor,
            self.time,
            self.facts,
        );
        let value = crate::app::accepted(response)
            .map_err(|error| format!("Work seed operation {}: {error}", self.sequence))?;
        self.time += 1;
        Ok(value
            .get("object")
            .ok_or("Work command omitted its object")?
            .clone())
    }

    fn create(
        &mut self,
        kind: &str,
        fields: serde_json::Value,
    ) -> crate::app::Result<serde_json::Value> {
        self.command(
            None,
            serde_json::json!({"type": "create", "kind": kind, "fields": fields}),
            crate::app::ACTOR,
        )
    }
}

fn open_workspace(root: &std::path::Path) -> crate::app::Result<kiln_web_service::work::Workspace> {
    let git_directory = root.join("work.git");
    git2::Repository::init_bare(&git_directory)?;
    std::fs::set_permissions(&git_directory, std::fs::Permissions::from_mode(0o700))?;
    let signer_seed_file = root.join("work.seed");
    let mut seed_bytes = [0_u8; 32];
    kiln_web_service::host::fill_random(&mut seed_bytes)
        .map_err(|error| format!("Example signer randomness unavailable: {error}"))?;
    std::fs::write(&signer_seed_file, seed_bytes)?;
    std::fs::set_permissions(&signer_seed_file, std::fs::Permissions::from_mode(0o600))?;
    Ok(kiln_web_service::work::Workspace::new(Some(
        kiln_web_service::work::Profile {
            schema: "kiln.web-work.v1".into(),
            git_directory,
            signer_seed_file,
            write_principals: vec![
                crate::app::ACTOR.into(),
                crate::state::work::COLLEAGUE.into(),
            ],
        },
    ))?)
}

fn create_planning_and_primary(
    writer: &mut Writer<'_>,
    now: i64,
    failure_run: &str,
) -> crate::app::Result<(
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
)> {
    let day = crate::state::work::DAY_MS;
    let id = crate::state::work::record_id;
    let team = writer.create("team", serde_json::json!({"title":"Platform engineering","description":"Synthetic team. Try a custom review status without implying CI success.","workflow":["review","blocked"]}))?;
    let initiative = writer.create("initiative", serde_json::json!({"title":"Make releases explainable","description":"Connect retained CI, exact-revision review and operator evidence.","status":"started","owner":crate::app::ACTOR,"start_at_ms":now-7*day,"due_at_ms":now+28*day}))?;
    let project = writer.create("project", serde_json::json!({"title":"Release confidence","description":"A sample planning project, not a CI project. Browse its milestone, cycle and linked issues.","status":"started","owner":crate::app::ACTOR,"team":id(&team)?,"initiative":id(&initiative)?,"start_at_ms":now-3*day,"due_at_ms":now+14*day}))?;
    let milestone = writer.create("milestone", serde_json::json!({"title":"Readable failure reports","description":"Failure diagnosis and exact evidence links ready for review.","project":id(&project)?,"team":id(&team)?,"due_at_ms":now+5*day}))?;
    let cycle = writer.create("cycle", serde_json::json!({"title":"Reliability cycle 07","description":"Current two-week work window.","team":id(&team)?,"start_at_ms":now-2*day,"due_at_ms":now+12*day}))?;
    let issue = writer.create("issue", serde_json::json!({"title":"Explain a failed test from its run","description":"## Reproduction\nOpen the linked synthetic run, inspect stderr, then compare its test report with the passing baseline.\n\n- [x] Retain exact source\n- [ ] Improve the failure explanation\n\nAll observations here are examples, not execution evidence.","status":"started","priority":1,"owner":crate::app::ACTOR,"assignees":[crate::app::ACTOR],"labels":["bug","ci","observability"],"team":id(&team)?,"project":id(&project)?,"milestone":id(&milestone)?,"cycle":id(&cycle)?,"initiative":id(&initiative)?,"due_at_ms":now+day,"links":[{"kind":"run","id":failure_run}]}))?;
    let issue = writer.command(
        Some(&issue),
        serde_json::json!({"type":"comment","body":"@local:operator The synthetic timeout is visible in stderr; please keep the exact run link when updating the issue.","mentions":[crate::app::ACTOR]}),
        crate::state::work::COLLEAGUE,
    )?;
    let comment = issue
        .pointer("/comments/0/id")
        .and_then(serde_json::Value::as_str)
        .ok_or("Comment id missing")?;
    let issue = writer.command(
        Some(&issue),
        serde_json::json!({"type":"react","comment":comment,"emoji":"👍","active":true}),
        crate::app::ACTOR,
    )?;
    let issue = writer.command(
        Some(&issue),
        serde_json::json!({"type":"update","body":"Failure text retained. Waiting for the revised explanation and a local review.","mentions":[crate::state::work::COLLEAGUE]}),
        crate::app::ACTOR,
    )?;
    Ok((team, initiative, project, milestone, cycle, issue))
}

fn create_remaining_records(
    writer: &mut Writer<'_>,
    now: i64,
    runs: &std::collections::BTreeMap<String, String>,
) -> crate::app::Result<crate::state::work::SeededRecords> {
    let day = crate::state::work::DAY_MS;
    let id = crate::state::work::record_id;
    let failure_run = runs
        .get("failure")
        .ok_or("Failure run missing for work links")?;
    let success_run = runs
        .get("success")
        .ok_or("Success run missing for work links")?;
    let (team, initiative, project, milestone, cycle, issue) =
        create_planning_and_primary(writer, now, failure_run)?;
    let child = writer.create("issue", serde_json::json!({"title":"Link the failing case to its source line","description":"Subissue of failure explanation. Try the relationships and linked CI sections.","parent":id(&issue)?,"status":"review","priority":2,"owner":crate::state::work::COLLEAGUE,"assignees":[crate::state::work::COLLEAGUE],"team":id(&team)?,"project":id(&project)?,"milestone":id(&milestone)?,"labels":["ui","review"],"links":[{"kind":"run","id":failure_run}]}))?;
    let blocked = writer.create("issue", serde_json::json!({"title":"Publish the operator walkthrough","description":"Blocked by the failure explanation; board status alone is not dependency completion.","status":"blocked","priority":3,"blocked_by":[id(&issue)?],"team":id(&team)?,"project":id(&project)?,"owner":crate::app::ACTOR,"labels":["docs"]}))?;
    let completed = writer.create("issue", serde_json::json!({"title":"Retain the passing baseline","description":"Sample completed planning item with an exact passing run link. Completion is a planning decision, not a release verdict.","status":"completed","priority":2,"team":id(&team)?,"project":id(&project)?,"assignees":[crate::state::work::COLLEAGUE],"links":[{"kind":"run","id":success_run}]}))?;
    let snoozed = writer.create("issue", serde_json::json!({"title":"Revisit worker heartbeat coverage","description":"Snoozed example: resume it through a normal issue status edit.","status":"snoozed","due_at_ms":now+3*day,"priority":4,"team":id(&team)?,"project":id(&project)?}))?;
    let duplicate = writer.create("issue", serde_json::json!({"title":"Duplicate: missing failure explanation","description":"Duplicates the retained report issue rather than silently disappearing.","status":"duplicate","duplicate_of":id(&issue)?,"team":id(&team)?}))?;
    let request = writer.create("request", serde_json::json!({"title":"Support a nightly evidence digest","description":"Incoming request. Use triage to accept, decline or snooze it while retaining its original source.","status":"triage","priority":2,"customer":"Example partner","source_url":"https://examples.invalid/requests/nightly-digest","labels":["feedback"]}))?;
    let accepted_request = writer.create("request", serde_json::json!({"title":"Make artifact identities copyable","description":"Accepted example request; the original customer/source stay immutable.","status":"started","owner":crate::app::ACTOR,"project":id(&project)?,"customer":"Example partner","source_url":"https://examples.invalid/requests/artifact-identity"}))?;
    let declined = writer.create("request", serde_json::json!({"title":"Treat all unknown outcomes as failed","description":"Declined: unknown provider outcomes must remain explicit until reconciliation.","status":"cancelled","owner":crate::state::work::COLLEAGUE,"customer":"Example operator","source_url":"https://examples.invalid/requests/unknown","labels":["declined"]}))?;
    let board = writer.create("view", serde_json::json!({"title":"Release work board","view":{"filters":{"kind":"issue","project":id(&project)?},"sort":"priority","group_by":"status","layout":"board","shared":true,"board":{"columns":["triage","backlog","started","review","blocked","completed"]}}}))?;
    let private = writer.create("view", serde_json::json!({"title":"My urgent work","view":{"filters":{"kind":"issue","assignee":crate::app::ACTOR},"sort":"priority","group_by":"status","layout":"list","shared":false}}))?;
    let ci_board = writer.create("view", serde_json::json!({"title":"Issues by linked CI project","view":{"filters":{"kind":"issue"},"sort":"updated","group_by":"ci_project","layout":"board","shared":true,"board":{"columns":[],"lane_by":"ci_project"}}}))?;
    let mut reminders = serde_json::Map::new();
    reminders.insert(id(&blocked)?.into(), serde_json::json!(now - day));
    let personal = writer.create("personal", serde_json::json!({"title":"Example attention preferences","personal":{"watched":[id(&issue)?,id(&child)?],"read":{},"favorites":[id(&board)?,id(&private)?,id(&issue)?],"reminders":reminders}}))?;
    Ok(crate::state::work::SeededRecords {
        team,
        initiative,
        project,
        milestone,
        cycle,
        issue,
        child,
        blocked,
        completed,
        snoozed,
        duplicate,
        request,
        accepted_request,
        declined,
        board,
        private,
        ci_board,
        personal,
    })
}

// r[impl kiln.web.exploration.scenario.coverage] r[impl kiln.web.exploration.scenario.local]
pub(crate) fn run(
    root: &std::path::Path,
    facts: &kiln_web_service::work::ci::CiFacts,
    runs: &std::collections::BTreeMap<String, String>,
) -> crate::app::Result<crate::state::work::Bundle> {
    let now_u64 = crate::app::now_ms()?;
    let workspace = open_workspace(root)?;
    let now = i64::try_from(now_u64)?;
    let mut writer = Writer {
        workspace: &workspace,
        facts,
        time: now - 2 * crate::state::work::DAY_MS,
        sequence: 0,
    };
    let records = create_remaining_records(&mut writer, now, runs)?;
    let examples = crate::state::work::examples::build(&records)?;
    Ok(crate::state::work::Bundle {
        workspace,
        examples,
    })
}
