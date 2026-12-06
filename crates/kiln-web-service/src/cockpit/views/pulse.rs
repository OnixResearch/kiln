//! Pure NASA-1975 monochrome SSR cards for live Fleet Pulse telemetry:
//! `LIVE SWARM FEED (bots.announce)` and `RECENT DEPLOYS & LATTICE VERDICTS`.

const MAX_SSR_SWARM_NEWS: usize = 8;
const MAX_SSR_DEPLOYS: usize = 6;
const MAX_SSR_LATTICE_RUNS: usize = 6;
const MAX_SSR_AUTHOR_CHARS: usize = 48;
const MAX_SSR_SNIPPET_CHARS: usize = 120;
const SHORT_COMMIT_CHARS: usize = 8;

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in raw.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

/// Normalize a raw `swarm-news` author string for compact SSR display.
///
/// Strips trailing `<email>` suffixes and `, session <uuid>` tags while keeping
/// the agent tool and host name readable.
#[must_use]
pub(crate) fn clean_swarm_author(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_email = trimmed
        .split_once('<')
        .map_or(trimmed, |(prefix, _)| prefix.trim());
    let without_session = without_email
        .split_once(", session ")
        .or_else(|| without_email.split_once(", Session "))
        .map_or(without_email, |(prefix, _)| prefix.trim());
    let cleaned = without_session.trim().trim_end_matches(',').trim();
    if cleaned.is_empty() {
        return "agent".to_owned();
    }
    truncate_chars(cleaned, MAX_SSR_AUTHOR_CHARS)
}

fn format_duration_ms(duration_ms: Option<u64>) -> String {
    let Some(ms) = duration_ms else {
        return "-".to_owned();
    };
    if ms >= 60_000 {
        let secs = ms / 1_000;
        format!("{}m {}s", secs / 60, secs % 60)
    } else if ms >= 1_000 {
        format!("{}.{}s", ms / 1_000, (ms % 1_000) / 100)
    } else {
        format!("{ms}ms")
    }
}

fn verdict_pill_class(verdict: &str) -> &'static str {
    if verdict.eq_ignore_ascii_case("succeeded")
        || verdict.eq_ignore_ascii_case("pass")
        || verdict.eq_ignore_ascii_case("passed")
        || verdict.eq_ignore_ascii_case("ok")
    {
        "pill ok"
    } else if verdict.eq_ignore_ascii_case("failed")
        || verdict.eq_ignore_ascii_case("fail")
        || verdict.eq_ignore_ascii_case("error")
    {
        "pill danger"
    } else {
        "pill warn"
    }
}

/// Renders a bounded SSR card for recent `bots.announce` swarm announcements.
#[must_use]
pub(crate) fn render_swarm_feed_card(news: &[crate::pulse::core::SwarmNewsSummary]) -> String {
    if news.is_empty() {
        return "<section class=\"card\"><div class=\"card-title\">LIVE SWARM FEED (bots.announce)</div><div class=\"muted mono\">No recent swarm announcements.</div></section>".to_owned();
    }
    let total = news.len();
    let shown = total.min(MAX_SSR_SWARM_NEWS);
    let mut rows = String::new();
    for item in news.iter().take(MAX_SSR_SWARM_NEWS) {
        let num = item.article_num;
        let author = crate::cockpit::core::util::escape_html(&clean_swarm_author(&item.author));
        let subject = crate::cockpit::core::util::escape_html(item.subject.trim());
        let posted = crate::cockpit::core::util::escape_html(item.posted_at.trim());
        let snippet_trimmed = item.snippet.trim();
        let snippet_html = if snippet_trimmed.is_empty()
            || snippet_trimmed.eq_ignore_ascii_case(item.subject.trim())
        {
            String::new()
        } else {
            format!(
                "<div class=\"muted\">{}</div>",
                crate::cockpit::core::util::escape_html(&truncate_chars(
                    snippet_trimmed,
                    MAX_SSR_SNIPPET_CHARS,
                )),
            )
        };
        rows.push_str(&format!(
            "<tr><td class=\"col-nowrap mono\">#{num}</td><td class=\"col-nowrap\"><strong>{author}</strong></td><td>{subject}{snippet_html}</td><td class=\"col-nowrap muted mono\">{posted}</td></tr>"
        ));
    }
    let badge = if total > shown {
        format!(" <span class=\"pill\">Showing {shown} of {total}</span>")
    } else {
        format!(" <span class=\"pill\">{shown}</span>")
    };
    format!(
        "<section class=\"card\"><div class=\"row\"><div class=\"row-head\"><div class=\"card-title\">LIVE SWARM FEED (bots.announce)</div>{badge}</div></div><div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>#</th><th>Author</th><th>Announcement</th><th>Posted</th></tr></thead><tbody>{rows}</tbody></table></div></section>"
    )
}

fn render_deploys_subtable(deploys: &[crate::pulse::core::DeployReceiptSummary]) -> String {
    if deploys.is_empty() {
        return String::new();
    }
    let shown = deploys.len().min(MAX_SSR_DEPLOYS);
    let mut rows = String::new();
    for receipt in deploys.iter().take(MAX_SSR_DEPLOYS) {
        let host = crate::cockpit::core::util::escape_html(receipt.host.trim());
        let service = receipt
            .service
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| "system".to_owned(), crate::cockpit::core::util::escape_html);
        let (smoke_cls, smoke_label) = if receipt.smoke_passed {
            ("pill ok", "SMOKE OK")
        } else {
            ("pill danger", "SMOKE FAIL")
        };
        let commit = receipt
            .git_commit
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(
                || "-".to_owned(),
                |sha| {
                    let short: String = sha.chars().take(SHORT_COMMIT_CHARS).collect();
                    crate::cockpit::core::util::escape_html(&short)
                },
            );
        let ts = crate::cockpit::core::util::escape_html(receipt.timestamp_utc.trim());
        rows.push_str(&format!(
            "<tr><td class=\"col-nowrap\"><strong>{host}</strong></td><td class=\"col-nowrap mono\">{service}</td><td class=\"col-nowrap\"><span class=\"{smoke_cls}\">{smoke_label}</span></td><td class=\"col-nowrap mono\">{commit}</td><td class=\"col-nowrap muted mono\">{ts}</td></tr>"
        ));
    }
    format!(
        "<div class=\"row\"><div class=\"row-full\"><div class=\"sub-title\">RECENT DEPLOYS ({shown})</div><div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Host</th><th>Target</th><th>Smoke</th><th>Commit</th><th>Timestamp</th></tr></thead><tbody>{rows}</tbody></table></div></div></div>"
    )
}

fn render_lattice_subtable(runs: &[crate::pulse::core::LatticeRunSummary]) -> String {
    if runs.is_empty() {
        return String::new();
    }
    let shown = runs.len().min(MAX_SSR_LATTICE_RUNS);
    let mut rows = String::new();
    for run in runs.iter().take(MAX_SSR_LATTICE_RUNS) {
        let workflow = crate::cockpit::core::util::escape_html(run.workflow.trim());
        let run_id = crate::cockpit::core::util::escape_html(run.run_id.trim());
        let verdict_cls = verdict_pill_class(&run.verdict);
        let verdict = crate::cockpit::core::util::escape_html(&run.verdict.to_ascii_uppercase());
        let nodes = if run.nodes_total > 0 {
            format!("{}/{} nodes", run.nodes_passed, run.nodes_total)
        } else {
            "-".to_owned()
        };
        let duration = format_duration_ms(run.duration_ms);
        rows.push_str(&format!(
            "<tr><td><strong>{workflow}</strong></td><td class=\"col-nowrap mono\">{run_id}</td><td class=\"col-nowrap\"><span class=\"{verdict_cls}\">{verdict}</span></td><td class=\"col-nowrap mono\">{nodes}</td><td class=\"col-nowrap muted mono\">{duration}</td></tr>"
        ));
    }
    format!(
        "<div class=\"row\"><div class=\"row-full\"><div class=\"sub-title\">LATTICE VERDICTS ({shown})</div><div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Workflow</th><th>Run</th><th>Verdict</th><th>Nodes</th><th>Duration</th></tr></thead><tbody>{rows}</tbody></table></div></div></div>"
    )
}

/// Renders a bounded SSR card combining recent host/service deploy receipts and
/// Lattice workflow gate verdicts.
#[must_use]
pub(crate) fn render_deploys_and_lattice_card(
    deploys: &[crate::pulse::core::DeployReceiptSummary],
    runs: &[crate::pulse::core::LatticeRunSummary],
) -> String {
    if deploys.is_empty() && runs.is_empty() {
        return "<section class=\"card\"><div class=\"card-title\">RECENT DEPLOYS &amp; LATTICE VERDICTS</div><div class=\"muted mono\">No recent deploy receipts or Lattice verdicts recorded.</div></section>".to_owned();
    }
    let deploys_html = render_deploys_subtable(deploys);
    let lattice_html = render_lattice_subtable(runs);
    format!(
        "<section class=\"card\"><div class=\"card-title\">RECENT DEPLOYS &amp; LATTICE VERDICTS</div>{deploys_html}{lattice_html}</section>"
    )
}

#[cfg(test)]
mod tests {
    use super::{
        clean_swarm_author, render_deploys_and_lattice_card, render_swarm_feed_card,
    };

    #[test]
    fn cleans_swarm_author_session_and_email_suffixes() {
        assert_eq!(
            clean_swarm_author("antigravity on britton-desktop, session 20f92de7-0602 <bot@swarm.blr.dev>"),
            "antigravity on britton-desktop"
        );
        assert_eq!(clean_swarm_author("omp on aspen3"), "omp on aspen3");
        assert_eq!(clean_swarm_author("   "), "agent");
    }

    #[test]
    fn renders_empty_swarm_feed_and_deploys_gracefully() {
        let feed = render_swarm_feed_card(&[]);
        assert!(feed.contains("LIVE SWARM FEED (bots.announce)"));
        assert!(feed.contains("No recent swarm announcements."));

        let deploys = render_deploys_and_lattice_card(&[], &[]);
        assert!(deploys.contains("RECENT DEPLOYS &amp; LATTICE VERDICTS"));
        assert!(deploys.contains("No recent deploy receipts or Lattice verdicts recorded."));
    }

    #[test]
    fn renders_swarm_feed_and_deploys_with_html_escaping_and_bounds() {
        let news = vec![crate::pulse::core::SwarmNewsSummary {
            article_num: 2130,
            group: "bots.announce".to_owned(),
            author: "antigravity on britton-desktop, session abc-123 <bot@swarm.blr.dev>"
                .to_owned(),
            subject: "Pass 9 <script>alert(1)</script> overhaul".to_owned(),
            posted_at: "2026-12-06T01:26:52Z".to_owned(),
            snippet: "Fixing OIDC & SSR <img src=x>".to_owned(),
        }];
        let feed = render_swarm_feed_card(&news);
        assert!(feed.contains("LIVE SWARM FEED (bots.announce)"));
        assert!(feed.contains("#2130"));
        assert!(feed.contains("antigravity on britton-desktop"));
        assert!(!feed.contains("abc-123"));
        assert!(feed.contains("Pass 9 &lt;script&gt;alert(1)&lt;/script&gt; overhaul"));
        assert!(feed.contains("Fixing OIDC &amp; SSR &lt;img src=x&gt;"));
        assert!(!feed.contains("<script>"));

        let deploys = vec![crate::pulse::core::DeployReceiptSummary {
            schema: "kiln.deploy-receipt.v1".to_owned(),
            host: "aspen3".to_owned(),
            service: Some("kiln-web-service".to_owned()),
            timestamp_utc: "2026-12-06T01:10:00Z".to_owned(),
            timestamp_ms: 1_796_519_400_000,
            git_commit: Some("abcdef1234567890".to_owned()),
            fence: Some(4229),
            smoke_passed: true,
            target_gen: None,
            receipt_digest: "b3:1234".to_owned(),
        }];
        let runs = vec![
            crate::pulse::core::LatticeRunSummary {
                run_id: "121".to_owned(),
                workflow: "kiln-coevolution-gate".to_owned(),
                verdict: "succeeded".to_owned(),
                nodes_passed: 10,
                nodes_total: 10,
                observed_at_ms: 1_796_519_400_000,
                duration_ms: Some(18_700),
                finished_at: Some("2026-12-06T01:10:00Z".to_owned()),
                active_stage: "complete".to_owned(),
                nodes: Vec::new(),
            },
            crate::pulse::core::LatticeRunSummary {
                run_id: "120".to_owned(),
                workflow: "bad<dag>".to_owned(),
                verdict: "failed".to_owned(),
                nodes_passed: 2,
                nodes_total: 5,
                observed_at_ms: 1_796_519_000_000,
                duration_ms: Some(450),
                finished_at: None,
                active_stage: "failed".to_owned(),
                nodes: Vec::new(),
            },
        ];
        let card = render_deploys_and_lattice_card(&deploys, &runs);
        assert!(card.contains("RECENT DEPLOYS (1)"));
        assert!(card.contains("aspen3"));
        assert!(card.contains("kiln-web-service"));
        assert!(card.contains("SMOKE OK"));
        assert!(card.contains("abcdef12"));
        assert!(card.contains("LATTICE VERDICTS (2)"));
        assert!(card.contains("kiln-coevolution-gate"));
        assert!(card.contains("SUCCEEDED"));
        assert!(card.contains("10/10 nodes"));
        assert!(card.contains("18.7s"));
        assert!(card.contains("bad&lt;dag&gt;"));
        assert!(card.contains("2/5 nodes"));
        assert!(card.contains("450ms"));
    }
}
