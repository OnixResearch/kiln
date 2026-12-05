// r[impl kiln.fleet.swarm.console]
/// Render the read-only list of all swarm runs.
#[must_use]
pub fn render_swarm_list_html(runs: &[kiln_core::fleet::SwarmRun]) -> String {
    let mut doc = super::HtmlDoc::with_capacity(2_048);
    doc.push_fmt(format_args!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1,viewport-fit=cover\">\
         <meta name=\"color-scheme\" content=\"light dark\">\
         <title>Kiln Swarms</title><link rel=\"icon\" type=\"image/svg+xml\" href=\"/favicon.svg\">\
         <link rel=\"stylesheet\" href=\"/identity.css\"><link rel=\"stylesheet\" href=\"/swarm-view.css\"></head><body>\
         <main class=\"shell\">\
         <header class=\"bar kiln-rule\"><div class=\"bar-brand\"><span class=\"brand-mark\" aria-hidden=\"true\"></span>\
         <div class=\"bar-title\"><div class=\"kiln-label\">KILN FACTORY // SWARMS</div><h1 class=\"title\">Kiln Swarm Runs</h1></div></div>\
         <div class=\"actions\"><a class=\"btn mod-on\" href=\"/cockpit/\">Steering Cockpit</a><a class=\"btn\" href=\"/cockpit\">SSR Cockpit</a><a class=\"btn\" href=\"/?page=runs\">Legacy Console</a></div></header>\
         <section class=\"card\"><h2>Active &amp; Retained Swarms</h2>\
         <p class=\"note\">Read-only projection. Board posts are untrusted data and never mutate Kiln authority.</p>"
    ));
    if runs.is_empty() {
        doc.push_str("<p class=\"empty\">No swarm runs recorded.</p>");
    } else {
        doc.push_str(
            "<div class=\"tbl-wrap\"><table><thead><tr><th>Run</th><th>Title</th><th>Phase</th>\
             <th>Members</th><th>Board</th><th>Budget</th><th>Repairs</th></tr></thead><tbody>",
        );
        for run in runs {
            render_run_row(&mut doc, run);
        }
        doc.push_str("</tbody></table></div>");
    }
    doc.push_str("</section></main></body></html>");
    doc.into_string()
}

fn render_run_row(doc: &mut super::HtmlDoc, run: &kiln_core::fleet::SwarmRun) {
    let id = super::escape_html(run.identity.as_str());
    let short = super::escape_html(
        run.identity
            .as_str()
            .get(..12)
            .unwrap_or(run.identity.as_str()),
    );
    let title = super::escape_html(&run.config.title);
    let phase = super::escape_html(&format!("{:?}", run.phase).to_ascii_lowercase());
    let active = run.active_member_count();
    let total = run.members.len();
    let head = run.board.head_seq();
    doc.push_fmt(format_args!(
        "<tr><td><a href=\"/fleet/swarms/{id}\"><code>{short}</code></a></td>\
         <td class=\"col-wrap\">{title}</td><td><span class=\"badge\">{phase}</span></td>\
         <td class=\"mono\">{active}/{total} (cap {})</td>\
         <td class=\"mono\">seq {head}</td>\
         <td class=\"mono\">{} / {}</td>\
         <td class=\"mono\">{} / {}</td></tr>",
        run.config.max_concurrency,
        run.budget.drawn_units,
        run.budget.ceiling_units,
        run.repair_round,
        run.config.max_repair_rounds,
    ));
}

// r[impl kiln.fleet.swarm.console] r[impl kiln.fleet.swarm.console.scenario.escaping_and_replay]
/// Render one swarm run's read-only Board, Roster, and Replayable Mention Graph
/// filtered to `up_to_seq` (defaults to the board head).
#[must_use]
pub fn render_swarm_detail_html(
    run: &kiln_core::fleet::SwarmRun,
    up_to_seq: Option<u64>,
) -> String {
    let graph = run.mention_graph(up_to_seq);
    let id = super::escape_html(run.identity.as_str());
    let title = super::escape_html(&run.config.title);
    let mut doc = super::HtmlDoc::with_capacity(8_192);
    doc.push_fmt(format_args!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1,viewport-fit=cover\">\
         <meta name=\"color-scheme\" content=\"light dark\">\
         <title>Swarm · {title}</title><link rel=\"icon\" type=\"image/svg+xml\" href=\"/favicon.svg\">\
         <link rel=\"stylesheet\" href=\"/identity.css\"><link rel=\"stylesheet\" href=\"/swarm-view.css\"></head><body>\
         <main class=\"shell\">\
         <header class=\"bar kiln-rule\"><div class=\"bar-brand\"><span class=\"brand-mark\" aria-hidden=\"true\"></span>\
         <div class=\"bar-title\"><div class=\"kiln-label\">KILN FACTORY // SWARM RUN</div><h1 class=\"title\">{title}</h1><div class=\"muted mono\">{id}</div></div></div>\
         <div class=\"actions\"><a class=\"btn mod-on\" href=\"/cockpit/\">Steering Cockpit</a><a class=\"btn\" href=\"/fleet/swarms\">All Swarms</a><a class=\"btn\" href=\"/cockpit\">SSR Cockpit</a><a class=\"btn\" href=\"/?page=runs\">Legacy Console</a></div></header>"
    ));
    render_summary_section(&mut doc, run, graph.up_to_seq, graph.head_seq);
    render_roster_section(&mut doc, run);
    render_graph_section(&mut doc, &id, &graph);
    render_board_section(&mut doc, run, graph.up_to_seq);
    doc.push_str("</main></body></html>");
    doc.into_string()
}

fn render_summary_section(
    doc: &mut super::HtmlDoc,
    run: &kiln_core::fleet::SwarmRun,
    cutoff: u64,
    head: u64,
) {
    let phase = super::escape_html(&format!("{:?}", run.phase).to_ascii_lowercase());
    let envelope = run
        .config
        .envelope
        .allowed_scopes
        .iter()
        .map(|s| super::escape_html(&s.text()))
        .collect::<Vec<_>>()
        .join(", ");
    doc.push_fmt(format_args!(
        "<section class=\"card\"><h2>Swarm Summary</h2><dl class=\"meta\">\
         <div><dt>Phase</dt><dd>{phase}</dd></div>\
         <div><dt>Concurrency</dt><dd>{} / {}</dd></div>\
         <div><dt>Budget Draw</dt><dd>{} / {}</dd></div>\
         <div><dt>Repair Rounds</dt><dd>{} / {}</dd></div>\
         <div><dt>Board Cursor</dt><dd>{cutoff} / {head}</dd></div>\
         <div><dt>Allowed Envelope</dt><dd>{envelope}</dd></div>",
        run.active_member_count(),
        run.config.max_concurrency,
        run.budget.drawn_units,
        run.budget.ceiling_units,
        run.repair_round,
        run.config.max_repair_rounds,
    ));
    if let Some(commit) = &run.approved_commit {
        doc.push_fmt(format_args!(
            "<div><dt>Approved Commit</dt><dd>{}</dd></div>",
            super::escape_html(commit)
        ));
    }
    if let Some(reason) = &run.escalation_reason {
        doc.push_fmt(format_args!(
            "<div><dt>Escalation Reason</dt><dd>{}</dd></div>",
            super::escape_html(reason)
        ));
    }
    doc.push_str("</dl></section>");
}

fn render_roster_section(doc: &mut super::HtmlDoc, run: &kiln_core::fleet::SwarmRun) {
    doc.push_str("<section class=\"card\"><h2>Roster</h2>");
    if run.members.is_empty() {
        doc.push_str("<p class=\"empty\">No members spawned.</p>");
    } else {
        doc.push_str(
            "<div class=\"tbl-wrap\"><table><thead><tr><th>Member</th><th>Role</th><th>State</th>\
             <th>Host</th><th>Harness</th><th>Model</th><th>Scope</th>\
             <th>Claim Fence</th><th>Budget Draw</th><th>Last Post</th></tr></thead><tbody>",
        );
        for member in run.members.values() {
            super::rows::render_member_row(doc, member);
        }
        doc.push_str("</tbody></table></div>");
    }
    doc.push_str("</section>");
}

fn render_graph_section(
    doc: &mut super::HtmlDoc,
    escaped_id: &str,
    graph: &kiln_core::fleet::MentionGraph,
) {
    let cutoff = graph.up_to_seq;
    let head = graph.head_seq;
    doc.push_fmt(format_args!(
        "<section class=\"card\"><h2>Replayable Mention Graph (seq &le; {cutoff})</h2>\
         <nav class=\"replay\" aria-label=\"Replay sequence cursor\"><span>Replay cursor:</span>"
    ));
    for seq in replay_steps(cutoff, head) {
        let active = if seq == cutoff {
            " class=\"active\""
        } else {
            ""
        };
        doc.push_fmt(format_args!(
            "<a href=\"/fleet/swarms/{escaped_id}?up_to_seq={seq}\"{active}>#{seq}</a>"
        ));
    }
    doc.push_str("</nav><div class=\"graph-wrap\">");
    super::diagram::render_mention_svg(doc, graph);
    super::diagram::render_edge_table(doc, graph);
    doc.push_str("</div></section>");
}

fn replay_steps(cutoff: u64, head: u64) -> Vec<u64> {
    let mut steps = Vec::with_capacity(33);
    steps.push(0);
    if head <= 32 {
        steps.extend(1..=head);
        return steps;
    }
    let stride = (head / 16).max(1);
    let mut cursor = stride;
    while cursor < head && steps.len() < 32 {
        steps.push(cursor);
        cursor = cursor.saturating_add(stride);
    }
    if cutoff > 0 {
        steps.push(cutoff.saturating_sub(1));
    }
    steps.push(cutoff);
    if cutoff < head {
        steps.push(cutoff.saturating_add(1));
    }
    steps.push(head);
    steps.sort_unstable();
    steps.dedup();
    steps
}

fn render_board_section(doc: &mut super::HtmlDoc, run: &kiln_core::fleet::SwarmRun, cutoff: u64) {
    let visible_posts: Vec<&kiln_core::fleet::BoardPost> = run
        .board
        .posts
        .iter()
        .filter(|post| post.seq <= cutoff)
        .collect();
    doc.push_fmt(format_args!(
        "<section class=\"card\"><h2>Board Feed (seq &le; {cutoff})</h2>\
         <p class=\"note\">Untrusted data: board post text never mutates claims, scopes, roles, or publication state.</p>"
    ));
    if visible_posts.is_empty() {
        doc.push_str("<p class=\"empty\">No board posts at or before this cursor.</p>");
    } else {
        doc.push_str(
            "<div class=\"tbl-wrap\"><table><thead><tr><th>Seq</th><th>Sender</th><th>Role</th><th>Kind</th>\
             <th>Mentions</th><th>Body</th></tr></thead><tbody>",
        );
        for post in visible_posts {
            super::rows::render_post_row(doc, post);
        }
        doc.push_str("</tbody></table></div>");
    }
    doc.push_str("</section>");
}
