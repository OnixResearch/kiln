const PAGE_SIZE: usize = 1;
const MAX_PAGES: usize = 32;
const MAX_LISTING_IDS: usize = 64;

#[derive(Debug)]
struct Listing {
    is_complete: bool,
    ids: Vec<String>,
}

// r[impl kiln.web.http_contract.served_matrix]
fn list_pages(mut fetch: impl FnMut(&str) -> super::parta::Observed) -> Listing {
    let mut listing = Listing {
        is_complete: false,
        ids: Vec::new(),
    };
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let target = match &cursor {
            Some(cursor) => format!("/api/runs?limit={PAGE_SIZE}&cursor={cursor}"),
            None => format!("/api/runs?limit={PAGE_SIZE}"),
        };
        let response = fetch(&target);
        if response.class != "ok" {
            return listing;
        }
        let Ok(page) = response.json() else {
            return listing;
        };
        let Some(rows) = page.get("runs").and_then(serde_json::Value::as_array) else {
            return listing;
        };
        for run in rows {
            if listing.ids.len() >= MAX_LISTING_IDS {
                return listing;
            }
            let Some(id) = run.get("id").and_then(serde_json::Value::as_str) else {
                return listing;
            };
            listing.ids.push(id.to_owned());
        }
        cursor = page
            .get("next_cursor")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        if cursor.is_none() {
            listing.is_complete = true;
            return listing;
        }
    }
    listing
}

pub fn assert_error_matrix(
    client: &super::partb::ServedClient<'_>,
    id: &str,
    tokens: (&str, &str, &str),
) -> crate::harness::TestResult {
    let (operator, worker, viewer) = tokens;
    client
        .get(
            "/api/projects",
            &"x".repeat(super::parta::TOKEN_LENGTH),
            "Error",
        )
        .assert_error("authentication", 401, "unauthorized")?;
    client.get("/api/projects", worker, "Error").assert_error(
        "authorization",
        403,
        "worker_scope",
    )?;
    client
        .get("/api/runbooks/dispatches", worker, "Error")
        .assert_error("authorization", 403, "worker_scope")?;
    let dispatches_ok = client.get("/api/runbooks/dispatches", viewer, "RunbookDispatchPage");
    assert_eq!(dispatches_ok.class, "ok", "{dispatches_ok:?}");
    client
        .get(
            "/api/runbooks/fanouts/rb-fanout-missing/rollup",
            viewer,
            "Error",
        )
        .assert_error("not_found", 404, "fanout_not_found")?;
    client
        .get(
            &format!("/api/runs/{id}/execution-binding"),
            viewer,
            "Error",
        )
        .assert_error("authorization", 403, "execution_binding_scope")?;
    client
        .get("/api/runs/no-such-run", operator, "Error")
        .assert_error("not_found", 404, "run_missing")?;
    client
        .get("/api/runs?limit=0", operator, "Error")
        .assert_error("unknown", 400, "page_bound")?;
    Ok(())
}

pub fn assert_pagination_cases(
    client: &super::partb::ServedClient<'_>,
    operator: &str,
    ids: &[String],
) -> crate::harness::TestResult {
    let listing = list_pages(|path| client.get(path, operator, "RunPage"));
    assert!(listing.is_complete, "{listing:?}");
    assert_eq!(listing.ids.len(), super::partb::RUN_COUNT);
    assert!(ids.iter().all(|id| listing.ids.contains(id)));
    // A real cursor, modified without changing its query, is refused by the
    // real server. Neither that refusal nor a lost follow-up is completion.
    let first = client.get(&format!("/api/runs?limit={PAGE_SIZE}"), operator, "RunPage");
    assert_eq!(first.class, "ok");
    let cursor = first
        .json()?
        .get("next_cursor")
        .and_then(serde_json::Value::as_str)
        .ok_or("next_cursor absent")?
        .to_owned();
    let refused = client.get(
        &format!("/api/runs?limit={PAGE_SIZE}&cursor={cursor}x"),
        operator,
        "Error",
    );
    refused.assert_error("unknown", 400, "cursor_invalid")?;
    let lost_listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let lost_addr = lost_listener.local_addr()?;
    drop(lost_listener);
    let lost_client = super::partb::ServedClient {
        addr: lost_addr,
        api: client.api,
        components: client.components,
    };
    let mut calls = 0_usize;
    let incomplete = list_pages(|path| {
        calls = calls.saturating_add(1);
        if calls == 1 {
            client.get(path, operator, "RunPage")
        } else {
            lost_client.get(path, operator, "RunPage")
        }
    });
    assert!(!incomplete.is_complete);
    assert_eq!(incomplete.ids.len(), PAGE_SIZE);
    let mut calls = 0_usize;
    let refused_listing = list_pages(|path| {
        calls = calls.saturating_add(1);
        if calls == 1 {
            client.get(path, operator, "RunPage")
        } else {
            client.get(&format!("{path}x"), operator, "RunPage")
        }
    });
    assert!(!refused_listing.is_complete);
    assert_eq!(refused_listing.ids.len(), PAGE_SIZE);
    Ok(())
}
