#[test]
fn profile_refuses_relative_paths_and_unknown_inputs() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("runtime.json");
    std::fs::write(
        &path,
        br#"{"schema":"kiln.native-runtime-evidence-profile.v1","implementation_database":"relative","bound_input_directory":"/tmp","transport_profile":"/tmp/t.json"}"#,
    )?;
    assert!(super::RuntimeEvidenceProfile::load(&path).is_err());
    std::fs::write(
        &path,
        br#"{"schema":"kiln.native-runtime-evidence-profile.v1","implementation_database":"/tmp/db","bound_input_directory":"/tmp","transport_profile":"/tmp/t.json","producer":"unbound"}"#,
    )?;
    assert!(super::RuntimeEvidenceProfile::load(&path).is_err());
    Ok(())
}

#[test]
fn profile_loads_only_existing_native_transport_v2() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let bound = root.path().join("bound");
    std::fs::create_dir(&bound)?;
    let transport = root.path().join("transport.json");
    let profile_path = root.path().join("runtime.json");
    let transport_json = |schema: &str| {
        serde_json::json!({
            "schema": schema,
            "lattice_program": "/nix/store/native-lattice/bin/lattice",
            "executable_blake3": "ab".repeat(32),
            "state_directory": root.path().join("state"),
            "output_directory": root.path().join("output"),
        })
    };
    let write = |schema: &str| -> Result<(), Box<dyn std::error::Error>> {
        std::fs::write(&transport, serde_json::to_vec(&transport_json(schema))?)?;
        std::fs::write(
            &profile_path,
            serde_json::to_vec(&serde_json::json!({
                "schema": super::PROFILE_SCHEMA,
                "implementation_database": root.path().join("owner.sqlite"),
                "bound_input_directory": bound,
                "transport_profile": transport,
            }))?,
        )?;
        Ok(())
    };
    write("kiln.lattice-implementation-cli.v2")?;
    assert!(super::RuntimeEvidenceProfile::load(&profile_path).is_ok());
    write("kiln.lattice-implementation-cli.v1")?;
    assert!(super::RuntimeEvidenceProfile::load(&profile_path).is_err());
    Ok(())
}

#[test]
fn worker_instance_requires_exact_work_attempt_fence_and_request_generation()
-> Result<(), Box<dyn std::error::Error>> {
    let work = kiln_core::types::ContentId::from_blake3_hex("ab".repeat(32))
        .map_err(|e| format!("{e:?}"))?;
    let attempt = kiln_core::types::ContentId::from_blake3_hex("cd".repeat(32))
        .map_err(|e| format!("{e:?}"))?;
    let request = kiln_core::types::ContentId::from_blake3_hex("ef".repeat(32))
        .map_err(|e| format!("{e:?}"))?;
    let mut instance: kiln_adapter_lattice::worker::inspect::NativeInstance =
        serde_json::from_value(serde_json::json!({
            "schema": "lattice.worker-instance-observation.v3",
            "source": "lattice.implementation-attempt-state.v1",
            "profile_revision": "12".repeat(32),
            "work_id": work,
            "attempt_id": attempt,
            "incarnation": request,
            "fence": 7,
            "binding_identity": "34".repeat(32),
            "definition_identity": format!("blake3:{}", "78".repeat(32)),
            "lifecycle": {"state": "terminal_observed", "disposition": "failed"},
            "cancellation": "not_requested",
            "host_reachability": {"support": "unknown", "owner": "kiln#49"},
            "allocation_liveness": {"support": "unknown", "owner": "kiln#49"},
            "observed_at_epoch_ms": 123,
            "state_digest": "56".repeat(32)
        }))?;
    assert!(super::reader::exact_instance(
        &instance, &work, &attempt, 7, &request
    ));
    assert!(!super::reader::exact_instance(
        &instance, &work, &attempt, 8, &request
    ));
    instance.work_id = "00".repeat(32);
    assert!(!super::reader::exact_instance(
        &instance, &work, &attempt, 7, &request
    ));
    instance.work_id = work.as_str().to_owned();
    instance.attempt_id = "00".repeat(32);
    assert!(!super::reader::exact_instance(
        &instance, &work, &attempt, 7, &request
    ));
    instance.attempt_id = attempt.as_str().to_owned();
    instance.incarnation = "00".repeat(32);
    assert!(!super::reader::exact_instance(
        &instance, &work, &attempt, 7, &request
    ));
    Ok(())
}

#[test]
fn zero_fence_never_reaches_canonical_owner() -> Result<(), Box<dyn std::error::Error>> {
    let profile = super::RuntimeEvidenceProfile {
        schema: super::PROFILE_SCHEMA.into(),
        implementation_database: "/unavailable".into(),
        bound_input_directory: "/unavailable".into(),
        transport_profile: "/unavailable".into(),
    };
    let id = kiln_core::types::ContentId::from_blake3_hex("ab".repeat(32))
        .map_err(|e| format!("{e:?}"))?;
    assert!(super::read_lattice(&profile, &id, &id, 0).is_err());
    Ok(())
}
