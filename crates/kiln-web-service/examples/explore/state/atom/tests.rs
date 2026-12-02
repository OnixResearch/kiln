//! Unit tests for offline feed catalog URL admission.

#[test]
fn catalog_urls_are_exact_and_never_fall_back_to_live_fetching() -> crate::app::Result {
    let (url, title) = crate::state::atom::catalog_url("https://examples.invalid/new.atom")?;
    assert_eq!(url, "https://examples.invalid/new.atom");
    assert_eq!(title, "New sample subscription");
    for url in [
        "https://upstream.invalid/new.atom",
        "https://examples.invalid.attacker.invalid/new.atom",
        "http://examples.invalid/new.atom",
        "https://user:secret@examples.invalid/new.atom",
        "https://examples.invalid/unknown.atom",
        "https://examples.invalid/new.atom?forward=https://upstream.invalid",
        "https://examples.invalid:8443/new.atom",
    ] {
        assert!(crate::state::atom::catalog_url(url).is_err(), "{url}");
    }
    Ok(())
}
