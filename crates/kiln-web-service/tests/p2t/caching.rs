fn verify_cold_and_not_modified(
    addr: std::net::SocketAddr,
    raw_web_js: &[u8],
) -> Result<(String, Vec<u8>), Box<dyn std::error::Error>> {
    // 1. Cold fetch of /web.js with Accept-Encoding: gzip.
    let cold = super::client::http_raw(&super::client::HttpSpec {
        addr,
        method: "GET",
        target: "/web.js",
        token: None,
        extra_headers: &[("Accept-Encoding", "gzip, deflate")],
        body: &[],
    })?;
    assert_eq!(cold.status, 200);
    assert_eq!(
        cold.headers.get("content-encoding").map(String::as_str),
        Some("gzip")
    );
    assert_eq!(
        cold.headers.get("vary").map(String::as_str),
        Some("Accept-Encoding")
    );
    assert_eq!(
        cold.headers.get("cache-control").map(String::as_str),
        Some("private, no-cache")
    );
    let etag_gzip = cold
        .headers
        .get("etag")
        .cloned()
        .ok_or("missing ETag header")?;
    assert!(
        etag_gzip.ends_with("-gzip\""),
        "expected gzip etag, got {etag_gzip}"
    );
    assert!(
        cold.body.len() < raw_web_js.len(),
        "compressed web.js ({}) should be smaller than raw ({})",
        cold.body.len(),
        raw_web_js.len()
    );
    let decoded = super::gunzip::verify_gzip(&cold.body)?;
    assert_eq!(decoded.as_slice(), raw_web_js);

    // 2. Conditional repeat request with matching ETag -> 304 Not Modified + empty body.
    let not_mod = super::client::http_raw(&super::client::HttpSpec {
        addr,
        method: "GET",
        target: "/web.js",
        token: None,
        extra_headers: &[("Accept-Encoding", "gzip"), ("If-None-Match", &etag_gzip)],
        body: &[],
    })?;
    assert_eq!(not_mod.status, 304);
    assert!(not_mod.body.is_empty(), "304 response must have empty body");
    assert_eq!(not_mod.headers.get("etag"), Some(&etag_gzip));
    assert_eq!(
        not_mod.headers.get("vary").map(String::as_str),
        Some("Accept-Encoding")
    );
    assert_eq!(
        not_mod.headers.get("cache-control").map(String::as_str),
        Some("private, no-cache")
    );
    Ok((etag_gzip, cold.body))
}

fn verify_mismatch_and_fallback(
    addr: std::net::SocketAddr,
    raw_web_js: &[u8],
    etag_gzip: &str,
    cold_body: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    // 3. Mismatched If-None-Match -> 200 OK with body.
    let mismatch = super::client::http_raw(&super::client::HttpSpec {
        addr,
        method: "GET",
        target: "/web.js",
        token: None,
        extra_headers: &[
            ("Accept-Encoding", "gzip"),
            ("If-None-Match", "\"000000000000000000000000-gzip\""),
        ],
        body: &[],
    })?;
    assert_eq!(mismatch.status, 200);
    assert_eq!(mismatch.body.as_slice(), cold_body);

    // 4. Cross-representation If-None-Match (gzip ETag sent with identity) -> 200 uncompressed.
    let cross = super::client::http_raw(&super::client::HttpSpec {
        addr,
        method: "GET",
        target: "/web.js",
        token: None,
        extra_headers: &[("If-None-Match", etag_gzip)],
        body: &[],
    })?;
    assert_eq!(cross.status, 200);
    assert!(!cross.headers.contains_key("content-encoding"));
    assert_eq!(cross.body.as_slice(), raw_web_js);
    let etag_identity = cross
        .headers
        .get("etag")
        .cloned()
        .ok_or("missing identity etag")?;
    assert_ne!(etag_identity, etag_gzip);

    // 5. Negative/unknown/malformed Accept-Encoding gracefully falls back to identity.
    let raw_web_css = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/web.css"));
    for bogus_ae in ["br, zstd", "gzip;q=bogus", "gzip;q=0", "invalid/encoding"] {
        let res = super::client::http_raw(&super::client::HttpSpec {
            addr,
            method: "GET",
            target: "/web.css",
            token: None,
            extra_headers: &[("Accept-Encoding", bogus_ae)],
            body: &[],
        })?;
        assert_eq!(res.status, 200, "AE={bogus_ae}");
        assert!(
            !res.headers.contains_key("content-encoding"),
            "unexpected encoding for {bogus_ae}"
        );
        assert_eq!(res.body.as_slice(), raw_web_css.as_slice());
    }
    Ok(())
}

#[test]
fn static_assets_etag_304_cache_control_and_gzip_negotiation()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let launched = super::spawn::launch_service(root.path(), "static", None, false)?;
    let raw_web_js = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/web.js"));
    let (etag_gzip, cold_body) = verify_cold_and_not_modified(launched.addr, raw_web_js)?;
    verify_mismatch_and_fallback(launched.addr, raw_web_js, &etag_gzip, &cold_body)?;
    Ok(())
}
