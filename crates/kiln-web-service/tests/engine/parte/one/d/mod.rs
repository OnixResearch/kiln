mod a;
mod b;
mod c;
mod e;

// r[verify kiln.web.feeds.publish.scenario.rendered]
// r[verify kiln.web.feeds.subscriptions.scenario.add]
// r[verify kiln.web.feeds.subscriptions.scenario.refresh]
// r[verify kiln.web.feeds.token.scenario.required]
// r[verify kiln.web.feeds.config.scenario.console]
#[test]
fn repository_feeds_and_external_subscription_round_trip() -> crate::support::TestResult {
    let (feed_port, feed_server) = a::spawn_external_feed_server()?;
    let env = a::setup_feed_env(feed_port)?;
    let key = a::fetch_repository_key(&env)?;
    b::verify_atom_and_revalidation(&env, &key)?;
    b::verify_feed_auth_and_variants(&env, &key)?;
    b::verify_rss_and_opml(&env, &key)?;
    let info = c::add_and_verify_subscription(&env)?;
    feed_server
        .join()
        .map_err(|_| "external feed server thread panicked".to_owned())??;
    c::verify_search(&env)?;
    c::verify_failed_add_and_toggle(&env, &info.id)?;
    c::verify_rename_and_export(&env, &info.id)?;
    e::verify_viewer_isolation(&env)?;
    e::verify_opml_import(&env, &info.id)?;
    e::verify_failed_refresh_retains_entries(&env, &info)?;
    e::verify_remove_and_token_rotation(&env, &key, &info.id)?;
    Ok(())
}
