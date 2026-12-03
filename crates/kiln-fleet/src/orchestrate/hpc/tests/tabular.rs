//! Parser tests for `sinfo` partitions and `squeue` job records.

#[test]
fn parse_sinfo_partitions_handles_gres_variants_and_time_limits() {
    let out = "\
gpu-a100*|up|1/3/0/4|32/96/0/128|1-00:00:00|gpu:a100:8(S:0-1)
cpu|up|2/2/0/4|16/48/0/64|infinite|(null)
gpu-fast|down|0/1/1/2|0/16/16/32|02:30:00|gpu:4
";
    let partitions = super::super::parse_sinfo_partitions(out);
    assert_eq!(partitions.len(), 3);
    let cpu = partitions.iter().find(|p| p.name == "cpu");
    assert_eq!(
        cpu,
        Some(&kiln_fleet_core::wire_types::SlurmPartitionDto {
            name: "cpu".to_owned(),
            state: "up".to_owned(),
            nodes_idle: 2,
            nodes_allocated: 2,
            nodes_total: 4,
            cpus_idle: 48,
            cpus_total: 64,
            gpus_idle: 0,
            gpus_total: 0,
            max_time_minutes: None,
        })
    );
    let a100 = partitions.iter().find(|p| p.name == "gpu-a100");
    assert_eq!(
        a100,
        Some(&kiln_fleet_core::wire_types::SlurmPartitionDto {
            name: "gpu-a100".to_owned(),
            state: "up".to_owned(),
            nodes_idle: 3,
            nodes_allocated: 1,
            nodes_total: 4,
            cpus_idle: 96,
            cpus_total: 128,
            gpus_idle: 24,
            gpus_total: 32,
            max_time_minutes: Some(1_440),
        })
    );
    let fast = partitions.iter().find(|p| p.name == "gpu-fast");
    assert_eq!(fast.map(|p| p.gpus_total), Some(8));
    assert_eq!(fast.and_then(|p| p.max_time_minutes), Some(150));
}

#[test]
fn parse_squeue_jobs_preserves_blake3_correlation_and_external_ref() {
    let out = "\
42001|kiln-train|gpu-a100|RUNNING|8|32G|gres/gpu:a100:2|01:02:03|04:00:00|gpu01|None
42002|kiln-test|cpu|PENDING|4|4096M|N/A|00:00|30:00|(null)|DependencyNeverSatisfied
";
    let jobs = super::super::parse_squeue_jobs(out);
    assert_eq!(jobs.len(), 2);
    for job in &jobs {
        assert!(
            kiln_fleet_core::wire_types::SlurmJobId::parse(&job.external_ref).is_ok(),
            "every emitted external_ref must roundtrip through canonical SlurmJobId: {}",
            job.external_ref
        );
    }
    let first = jobs.first();
    assert_eq!(first.map(|j| j.external_ref.as_str()), Some("slurm:42001"));
    assert_eq!(first.map(|j| j.correlation_id.len()), Some(64));
    assert_eq!(first.map(|j| j.phase.as_str()), Some("running"));
    assert_eq!(first.map(|j| j.memory_mb), Some(32_768));
    assert_eq!(first.map(|j| j.gpus), Some(2));
    assert_eq!(first.and_then(|j| j.elapsed_secs), Some(3_723));
    assert_eq!(first.and_then(|j| j.time_limit_minutes), Some(240));
    assert_eq!(first.and_then(|j| j.node_list.as_deref()), Some("gpu01"));
    assert_eq!(first.and_then(|j| j.reason.as_deref()), None);

    let second = jobs.get(1);
    assert_eq!(second.map(|j| j.external_ref.as_str()), Some("slurm:42002"));
    assert_eq!(second.map(|j| j.phase.as_str()), Some("queued"));
    assert_eq!(second.map(|j| j.memory_mb), Some(4_096));
    assert_eq!(second.map(|j| j.gpus), Some(0));
    assert_eq!(second.and_then(|j| j.node_list.as_deref()), None);
    assert_eq!(
        second.and_then(|j| j.reason.as_deref()),
        Some("DependencyNeverSatisfied")
    );
}
