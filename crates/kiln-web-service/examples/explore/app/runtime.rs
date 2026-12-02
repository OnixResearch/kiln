//! Disposable workspace state holding all seeded synthetic stores and routers.

pub(crate) struct Workspace {
    pub(crate) ci: crate::pipeline::seed::Bundle,
    pub(crate) work: crate::state::work::Bundle,
    pub(crate) review: crate::state::critique::Bundle,
    pub(crate) feeds: crate::state::atom::Catalog,
    pub(crate) campaign: std::path::PathBuf,
    pub(crate) campaign_controls: kiln_web_service::campaign_controls::Controls,
    pub(crate) examples: Vec<crate::app::cases::Example>,
    pub(crate) workspace_id: String,
}

fn static_examples() -> [crate::app::cases::Example; 9] {
    [
        crate::app::cases::Example::new(
            "Guide, keyboard reference and command palette",
            "/?page=guide",
            "Read the numbered register, state legend and shortcuts. Press Ctrl K to jump to any destination.",
        ),
        crate::app::cases::Example::new(
            "Evidence entry point",
            "/?page=evidence",
            "Choose a retained synthetic run, then inspect its exact source, execution and evidence. Evidence is not acceptance authority.",
        ),
        crate::app::cases::Example::new(
            "Appearance, density and session",
            "/?page=settings",
            "Switch light/dark/system and comfortable/compact density. Clear session removes private views; reload reconnects the synthetic local identity.",
        ),
        crate::app::cases::Example::new(
            "Retained activity and audit decisions",
            "/?page=activity",
            "Inspect events from the seeded local commands, filter them and follow an exact run.",
        ),
        crate::app::cases::Example::new(
            "Capacity and retention",
            "/?page=operations",
            "Inspect occupied slots, queued requests, retention limits and local state. No pruning or real worker operation occurs.",
        ),
        crate::app::cases::Example::new(
            "Agents, worker instances, compute and serving",
            "/?page=workers",
            "Inspect four distinct synthetic observation families and exact-work readiness. Use the fictional all-a 64-hex work identity to explore a disconnected, non-authorizing explanation; no provider is contacted.",
        ),
        crate::app::cases::Example::new(
            "Selected Cairn campaign: ready work beside planning, review and lifecycle waits",
            "/?page=workers&worker_campaign=synthetic-selected-cairn",
            "Inspect every selected member and the selection hold that keeps it waiting while an independent ready member is the proposed next action, plus partial enumeration, stale review/check evidence, distinct completion goals and unknown aggregate budget. This synthetic campaign uses the real canonical store and read-only projection, not live Cairn or worker evidence.",
        ),
        crate::app::cases::Example::new(
            "Campaign decision inbox and admission controls",
            "/?page=workers&worker_campaign=synthetic-selected-cairn",
            "Answer the synthetic required review or lifecycle preference, issue the waiting experiment question once the outstanding bound frees, then pause, continue or cancel admission. Each command goes through the real canonical owner with a request ID; replays, stale versions and refusals stay visible. No worker or provider is contacted.",
        ),
        crate::app::cases::Example::new(
            "Start a configured campaign from a frozen preview",
            "/?page=workers",
            "Open \"Start a configured campaign\" to compare a startable synthetic definition with one whose verified pull request goal its native no-PR route does not offer, then start the first and inspect its new campaign.",
        ),
    ]
}

fn derive_workspace_id() -> crate::app::Result<String> {
    let mut random = [0u8; 16];
    kiln_web_service::host::fill_random(&mut random)
        .map_err(|e| format!("random workspace id unavailable: {e}"))?;
    Ok(blake3::hash(&random).to_hex().to_string())
}

impl Workspace {
    // r[impl kiln.web.exploration] r[impl kiln.web.exploration.scenario.local]
    pub(crate) fn seed(root: &std::path::Path, port: u16) -> crate::app::Result<Self> {
        let mut ci = crate::pipeline::seed::run(root, port)?;
        let mut work = crate::state::work::seed::run(root, &ci.engine.work_ci_facts(), &ci.runs)?;
        let mut review = crate::state::critique::seed(root, &mut ci.engine)?;
        let feeds = crate::state::atom::Catalog::seed(&format!("http://127.0.0.1:{port}"))?;
        let campaign = crate::state::camp::seed::run(root)?;
        let campaign_controls = crate::state::camp::controls::build(root, &campaign)?;
        let mut examples = std::mem::take(&mut ci.examples);
        examples.append(&mut work.examples);
        examples.append(&mut review.examples);
        examples.extend(feeds.examples());
        examples.extend(static_examples());
        examples.extend(crate::state::camp::examples());
        let workspace_id = derive_workspace_id()?;
        Ok(Self {
            ci,
            work,
            review,
            feeds,
            campaign,
            campaign_controls,
            examples,
            workspace_id,
        })
    }

    pub(crate) fn route(
        &mut self,
        req: &crate::app::net::http::Request,
    ) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
        let path = req.target.split('?').next().unwrap_or("");
        let principal = kiln_web_service::access::Principal {
            id: crate::app::ACTOR.into(),
            label: "Synthetic example operator".into(),
            role: kiln_web_service::engine::Role::Operator,
            agent: None,
        };
        if let Some(resp) = crate::app::routes::handle_examples(self, req, path, &principal)? {
            return Ok(resp);
        }
        if let Some(resp) = crate::app::routes::nodes::handle_fleet(req, path)? {
            return Ok(resp);
        }
        if let Some(resp) =
            crate::app::routes::stores::handle_implementation(self, req, path, &principal)?
        {
            return Ok(resp);
        }
        if let Some(resp) = crate::app::routes::stores::handle_domains(self, req, path)? {
            return Ok(resp);
        }
        if path.starts_with("/api/") {
            return crate::app::routes::handle_ci_api(self, req, path, &principal);
        }
        if req.method != "GET" {
            return Ok(crate::app::error(405, "This resource is read-only"));
        }
        Ok(crate::app::net::assets::resolve(path))
    }
}
