#[test]
fn upload_checks_all_binding_dimensions_hash_and_absence_without_inventing_tests()
-> super::TestResult {
    let original = super::upload(super::MIXED, kiln_web_service::reports::ReportKind::Junit);
    let wire = serde_json::to_value(&original)?;
    let decoded: kiln_web_service::reports::ReportUpload = serde_json::from_value(wire.clone())?;
    let (report, retained_bytes) =
        kiln_web_service::reports::validate_upload(&decoded, &super::binding())?
            .ok_or("retained report absent")?;
    assert_eq!(retained_bytes, super::MIXED);
    assert_eq!(report.source_bytes, retained_bytes.len());
    assert_eq!(report.tests.ok_or("test report absent")?.failed, 1);
    let mut unknown = wire.clone();
    unknown
        .as_object_mut()
        .ok_or("upload object absent")?
        .insert("foreign_run_id".into(), serde_json::json!("other-run"));
    assert!(serde_json::from_value::<kiln_web_service::reports::ReportUpload>(unknown).is_err());
    let encoded = serde_json::to_string(&wire)?;
    let duplicate = format!(
        "{{\"run_id\":\"other-run\",{}",
        encoded.strip_prefix('{').ok_or("JSON object absent")?
    );
    assert!(serde_json::from_str::<kiln_web_service::reports::ReportUpload>(&duplicate).is_err());
    for key in [
        "run_id",
        "source_revision",
        "attempt_id",
        "node_id",
        "execution",
    ] {
        let mut changed = wire.clone();
        let slot = changed.get_mut(key).ok_or("binding field absent")?;
        *slot = if key == "execution" {
            serde_json::json!({"native_id":"other"})
        } else {
            serde_json::json!("other")
        };
        let changed: kiln_web_service::reports::ReportUpload = serde_json::from_value(changed)?;
        assert!(kiln_web_service::reports::validate_upload(&changed, &super::binding()).is_err());
    }
    let mut changed = original.clone();
    changed.blake3 = Some(kiln_web_service::reports::Blake3Hex::parse("0".repeat(64))?);
    assert!(kiln_web_service::reports::validate_upload(&changed, &super::binding()).is_err());
    changed = original.clone();
    changed.name = "../report.xml".into();
    assert!(kiln_web_service::reports::validate_upload(&changed, &super::binding()).is_err());
    let mut missing = original;
    missing.body_base64 = None;
    missing.blake3 = None;
    missing.unavailable = Some("missing".into());
    assert_eq!(
        kiln_web_service::reports::validate_upload(&missing, &super::binding())?,
        None
    );
    missing.body_base64 = Some(String::new());
    assert!(kiln_web_service::reports::validate_upload(&missing, &super::binding()).is_err());
    Ok(())
}

fn assert_native_evidence(
    kind: kiln_web_service::reports::ReportKind,
    native: &serde_json::Value,
) -> super::TestResult {
    let report = kiln_web_service::reports::parse(kind, super::GATE, &super::binding())?;
    assert_eq!(report.tests, None);
    let evidence = report.evidence.ok_or("evidence report absent")?;
    assert_eq!(evidence.document, *native);
    assert!(!evidence.accepted_gate);
    assert!(
        evidence
            .fields
            .iter()
            .any(|f| f.path == "/result/verdict" && f.value == "block")
    );
    let non_claim = native
        .pointer("/non_claims/0")
        .unwrap_or(&serde_json::Value::Null);
    assert!(
        evidence
            .fields
            .iter()
            .any(|f| f.path == "/non_claims/0" && &f.value == non_claim)
    );
    let identity = native
        .pointer("/identity")
        .unwrap_or(&serde_json::Value::Null);
    assert!(
        evidence
            .links
            .iter()
            .any(|f| f.path == "/identity" && &f.value == identity)
    );
    Ok(())
}

#[test]
fn native_gate_review_provenance_retain_verdicts_identities_nonclaims_without_acceptance()
-> super::TestResult {
    let native: serde_json::Value = serde_json::from_slice(super::GATE)?;
    for kind in [
        kiln_web_service::reports::ReportKind::Gate,
        kiln_web_service::reports::ReportKind::Review,
        kiln_web_service::reports::ReportKind::Provenance,
    ] {
        assert_native_evidence(kind, &native)?;
    }
    let envelope = serde_json::json!({"binding": super::binding(), "document": native});
    assert!(
        kiln_web_service::reports::parse(
            kiln_web_service::reports::ReportKind::Gate,
            &serde_json::to_vec(&envelope)?,
            &super::binding()
        )
        .is_ok()
    );
    let mut stale = envelope;
    *stale
        .pointer_mut("/binding/attempt_id")
        .ok_or("binding attempt absent")? = serde_json::json!("other-attempt");
    assert!(
        kiln_web_service::reports::parse(
            kiln_web_service::reports::ReportKind::Gate,
            &serde_json::to_vec(&stale)?,
            &super::binding()
        )
        .is_err()
    );
    let stale_native = serde_json::json!({"attempt_id":"other-attempt","verdict":"pass"});
    assert!(
        kiln_web_service::reports::parse(
            kiln_web_service::reports::ReportKind::Review,
            &serde_json::to_vec(&stale_native)?,
            &super::binding()
        )
        .is_err()
    );
    assert!(
        kiln_web_service::reports::parse(
            kiln_web_service::reports::ReportKind::Provenance,
            b"{\"verdict\":\"block\",\"verdict\":\"pass\"}",
            &super::binding()
        )
        .is_err()
    );
    assert!(
        kiln_web_service::reports::parse(
            kiln_web_service::reports::ReportKind::Provenance,
            b"{\"value\":1e999}",
            &super::binding()
        )
        .is_err()
    );
    let containers = serde_json::to_vec(&serde_json::json!({
        "items": vec![serde_json::json!({}); kiln_web_service::reports::MAX_ITEMS]
    }))?;
    assert!(
        kiln_web_service::reports::parse(
            kiln_web_service::reports::ReportKind::Provenance,
            &containers,
            &super::binding()
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn declaration_paths_reject_escapes_and_empty_reports_leave_old_step_serialization_unchanged()
-> super::TestResult {
    for path in ["../x", "/x", "a/../x", "a/./x", "a//x", "a\\x", "a/\nx"] {
        assert!(!kiln_web_service::reports::safe_relative_path(
            std::path::Path::new(path)
        ));
    }
    assert!(kiln_web_service::reports::safe_relative_path(
        std::path::Path::new("build/test-results.xml")
    ));
    let old = serde_json::json!({
        "node_id": "test",
        "program": "/bin/true",
        "argv": [],
        "environment": {},
        "artifacts": []
    });
    let step: kiln_web_service::worker::Step = serde_json::from_value(old.clone())?;
    assert_eq!(serde_json::to_value(step)?, old);
    Ok(())
}
