pub fn verify_atom_and_revalidation(
    env: &super::a::FeedEnv,
    key: &str,
) -> crate::support::TestResult {
    let url = format!(
        "{}/feeds/{key}.xml?token={}",
        env.profile.origin, env.feed_token
    );
    let feed = env.client.get(&url).send().map_err(crate::support::err)?;
    assert_eq!(feed.status(), 200);
    assert!(
        super::super::helpers::header_str(&feed, "content-type")
            .is_some_and(|value| value.starts_with("application/atom+xml"))
    );
    let etag = super::super::helpers::header_str(&feed, "etag")
        .ok_or_else(|| "fixture etag missing".to_owned())?
        .to_owned();
    assert_eq!(
        super::super::helpers::header_str(&feed, "cache-control"),
        Some("no-cache")
    );
    let xml = feed.text().map_err(crate::support::err)?;
    assert!(xml.contains("<feed xmlns=\"http://www.w3.org/2005/Atom\">"));
    // r[verify kiln.web.feeds.publish.scenario.revalidate]
    let conditional = env
        .client
        .get(&url)
        .header("If-None-Match", &etag)
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(conditional.status(), 304);
    assert!(conditional.headers().get("content-length").is_none());
    assert!(conditional.text().map_err(crate::support::err)?.is_empty());
    Ok(())
}

fn assert_get_status(
    client: &reqwest::blocking::Client,
    url: &str,
    bearer: Option<&str>,
    expected: u16,
) -> crate::support::TestResult {
    let request = client.get(url);
    let request = match bearer {
        Some(token) => request.bearer_auth(token),
        None => request,
    };
    let response = request.send().map_err(crate::support::err)?;
    assert_eq!(response.status(), expected);
    Ok(())
}

pub fn verify_feed_auth_and_variants(
    env: &super::a::FeedEnv,
    key: &str,
) -> crate::support::TestResult {
    let origin = &env.profile.origin;
    let token = &env.feed_token;
    let bad_token = "d".repeat(64);
    assert_get_status(
        &env.client,
        &format!("{origin}/feeds/{key}.xml?token={bad_token}"),
        None,
        403,
    )?;
    assert_get_status(&env.client, &format!("{origin}/feeds/{key}.xml"), None, 400)?;
    assert_get_status(
        &env.client,
        &format!("{origin}/feeds.xml?token={token}"),
        None,
        200,
    )?;
    assert_get_status(
        &env.client,
        &format!("{origin}/feeds/{}.xml?token={token}", "f".repeat(64)),
        None,
        404,
    )?;
    assert_get_status(
        &env.client,
        &format!("{origin}/feeds/{key}.xml"),
        Some(token),
        200,
    )?;
    assert_get_status(
        &env.client,
        &format!("{origin}/feeds/{key}.xml"),
        Some(&bad_token),
        403,
    )?;
    Ok(())
}

pub fn verify_rss_and_opml(env: &super::a::FeedEnv, key: &str) -> crate::support::TestResult {
    let origin = &env.profile.origin;
    let token = &env.feed_token;
    // r[verify kiln.web.feeds.publish.scenario.rss]
    let rss = env
        .client
        .get(format!("{origin}/feeds/{key}.rss?token={token}"))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(rss.status(), 200);
    assert!(
        super::super::helpers::header_str(&rss, "content-type")
            .is_some_and(|value| value.starts_with("application/rss+xml"))
    );
    assert!(
        rss.text()
            .map_err(crate::support::err)?
            .contains("<rss version=\"2.0\">")
    );
    assert_eq!(
        env.client
            .get(format!("{origin}/feeds.rss?token={token}"))
            .send()
            .map_err(crate::support::err)?
            .status(),
        200
    );
    // r[verify kiln.web.feeds.publish.scenario.opml]
    let opml = env
        .client
        .get(format!("{origin}/feeds.opml?token={token}"))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(opml.status(), 200);
    assert!(
        super::super::helpers::header_str(&opml, "content-type")
            .is_some_and(|value| value.starts_with("text/x-opml"))
    );
    let opml = opml.text().map_err(crate::support::err)?;
    assert!(opml.contains("<opml version=\"2.0\">"));
    assert!(opml.contains("xmlUrl=\""));
    assert!(opml.contains("token="));
    Ok(())
}
