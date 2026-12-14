//! Shared forge job-runner unit test suite macro (`job_tests.rs`),
//! consolidated across `kiln-adapter-gitea` and `kiln-adapter-github`.

/// Generate the shared forge job-profile, exact-checkout, tree-materialization,
/// and deadline/cancellation/output-overflow unit tests.
#[macro_export]
macro_rules! define_forge_job_tests {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        forbidden_env_var: $forbidden_env:literal,
        make_profile: |$script_var:ident| $make_profile:block $(,)?
    ) => {
        fn profile($script_var: &str) -> JobProfile $make_profile

        fn commit(repository: &git2::Repository, name: &str, content: &[u8], mode: i32) -> String {
            let blob = repository.blob(content).unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            let mut builder = repository.treebuilder(None).unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            builder.insert(name, blob, mode).unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            let tree_id = builder.write().unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            let tree = repository.find_tree(tree_id).unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            let signature =
                git2::Signature::now("fixture", "fixture@example.invalid").unwrap_or_else(|error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                });
            repository
                .commit(None, &signature, &signature, "fixture", &tree, &[])
                .unwrap_or_else(|error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                })
                .to_string()
        }

        fn context(profile: &JobProfile, revision: &str) -> SourceContext {
            admit_source_context(profile, $prefix, "example/project", revision).unwrap_or_else(
                |error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                },
            )
        }

        #[test]
        fn rejects_wrong_source_and_profile_bytes_before_execution() {
            let root = tempfile::tempdir().unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            let profile = profile("exit 0");
            let revision = "1234567890abcdef1234567890abcdef12345678";
            assert!(admit_source_context(&profile, "git", "example/project", revision).is_err());
            assert!(admit_source_context(&profile, $prefix, "other/project", revision).is_err());
            for revision in [
                "main",
                "0000000000000000000000000000000000000000",
                "1234567890abcdef1234567890abcdef1234567Z",
            ] {
                assert!(
                    admit_source_context(&profile, $prefix, "example/project", revision).is_err()
                );
            }
            let path = root.path().join("profile.json");
            let bytes = serde_json::to_vec(&profile).unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            let identity = blake3::hash(&bytes).to_hex().to_string();
            std::fs::write(&path, &bytes).unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            assert_eq!(
                load_job_profile(&path, &identity).unwrap_or_else(|error| unreachable!(
                    "identity-bound fixture profile must load: {error:?}"
                )),
                profile
            );
            std::fs::write(&path, [bytes.as_slice(), b"\n"].concat()).unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            assert!(load_job_profile(&path, &identity).is_err());
            std::fs::write(&path, vec![b' '; MAXIMUM_PROFILE_BYTES.saturating_add(1)])
                .unwrap_or_else(|error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                });
            assert!(load_job_profile(&path, &identity).is_err());
            let mut unsafe_profile = profile.clone();
            unsafe_profile
                .environment
                .insert($forbidden_env.to_owned(), "not-forwarded".to_owned());
            assert!(admit_job_profile(&unsafe_profile).is_err());
            unsafe_profile = profile;
            unsafe_profile.program_path = std::path::PathBuf::from("sh");
            assert!(admit_job_profile(&unsafe_profile).is_err());
        }

        #[test]
        fn exact_checkout_content_and_real_exit_outcome() {
            let root = tempfile::tempdir().unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            let repository =
                git2::Repository::init_bare(root.path().join("objects")).unwrap_or_else(|error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                });
            let revision = commit(
                &repository,
                "source.txt",
                b"exact admitted bytes\n",
                0o100_644,
            );
            let script = format!(
                "IFS= read -r line < source.txt; test \"$line\" = 'exact admitted bytes' && test ! -e .git && test \"$CI\" = true && test -z \"${{HOME+x}}\" && test -z \"${{{}+x}}\"",
                $forbidden_env
            );
            let mut profile = profile(&script);
            let context = context(&profile, &revision);
            let checkout = root.path().join("checkout");
            let canonical = prepare_checkout(&profile, &revision, &repository, &checkout)
                .unwrap_or_else(|error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                });
            let success = execute_command(&profile, &context, canonical.clone(), &checkout, None)
                .unwrap_or_else(|error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                });
            assert!(success.successful());
            assert_eq!(
                std::fs::read(checkout.join("source.txt")).unwrap_or_else(|error| unreachable!(
                    "admitted source fixture must be materialized: {error}"
                )),
                b"exact admitted bytes\n"
            );
            *profile.args.get_mut(1).unwrap_or_else(|| {
                unreachable!("reviewed shell fixture must declare its script argument")
            }) = "exit 23".to_owned();
            let failure = execute_command(&profile, &context, canonical, &checkout, None)
                .unwrap_or_else(|error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                });
            assert_eq!(
                failure.termination,
                JobTermination::Exited {
                    code: Some(23),
                    signal: None
                }
            );
            assert!(!failure.successful());
        }

        #[test]
        fn missing_unsafe_and_oversized_tree_never_materialize() {
            let root = tempfile::tempdir().unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            let repository =
                git2::Repository::init_bare(root.path().join("objects")).unwrap_or_else(|error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                });
            let mut profile = profile("exit 0");
            let checkout = root.path().join("checkout");
            assert!(
                prepare_checkout(
                    &profile,
                    "1234567890abcdef1234567890abcdef12345678",
                    &repository,
                    &checkout
                )
                .is_err()
            );
            assert!(!checkout.exists());
            let symlink = commit(&repository, "escape", b"../../outside", 0o120_000);
            assert!(prepare_checkout(&profile, &symlink, &repository, &checkout).is_err());
            assert!(!checkout.exists());
            let large = commit(&repository, "large", b"oversized", 0o100_644);
            profile.snapshot_limits.max_file_bytes = 4;
            assert!(prepare_checkout(&profile, &large, &repository, &checkout).is_err());
            assert!(!checkout.exists());
            profile.snapshot_limits.max_file_bytes = 4096;
            profile.snapshot_limits.max_total_bytes = 4;
            assert!(prepare_checkout(&profile, &large, &repository, &checkout).is_err());
            assert!(!checkout.exists());
        }

        #[test]
        fn deadline_cancellation_and_output_overflow_are_not_success() {
            let root = tempfile::tempdir().unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            let repository =
                git2::Repository::init_bare(root.path().join("objects")).unwrap_or_else(|error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                });
            let revision = commit(&repository, "source.txt", b"source", 0o100_644);
            let mut profile = profile("while :; do :; done");
            profile.command_timeout_ms = 40;
            let context = context(&profile, &revision);
            let checkout = root.path().join("checkout");
            let canonical = prepare_checkout(&profile, &revision, &repository, &checkout)
                .unwrap_or_else(|error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                });
            let timeout = execute_command(&profile, &context, canonical.clone(), &checkout, None)
                .unwrap_or_else(|error| {
                    unreachable!(
                        concat!($display, " source/job fixture operation failed: {:?}"),
                        error
                    )
                });
            assert_eq!(timeout.termination, JobTermination::TimedOut);
            assert!(!timeout.successful());
            let cancellation = std::sync::atomic::AtomicBool::new(true);
            let cancelled = execute_command(
                &profile,
                &context,
                canonical.clone(),
                &checkout,
                Some(&cancellation),
            )
            .unwrap_or_else(|error| {
                unreachable!(
                    concat!($display, " source/job fixture operation failed: {:?}"),
                    error
                )
            });
            assert_eq!(cancelled.termination, JobTermination::Cancelled);
            assert!(cancellation.load(std::sync::atomic::Ordering::Relaxed));
            profile.command_timeout_ms = 2000;
            profile.maximum_output_bytes = 8;
            *profile.args.get_mut(1).unwrap_or_else(|| {
                unreachable!("reviewed shell fixture must declare its script argument")
            }) = "printf '12345678'".to_owned();
            let exact_bound =
                execute_command(&profile, &context, canonical.clone(), &checkout, None)
                    .unwrap_or_else(|error| {
                        unreachable!(
                            concat!($display, " source/job fixture operation failed: {:?}"),
                            error
                        )
                    });
            assert!(exact_bound.successful());
            for command in ["printf 'excess output'", "printf 'excess output' >&2"] {
                *profile.args.get_mut(1).unwrap_or_else(|| {
                    unreachable!("reviewed shell fixture must declare its script argument")
                }) = command.to_owned();
                let overflow =
                    execute_command(&profile, &context, canonical.clone(), &checkout, None)
                        .unwrap_or_else(|error| {
                            unreachable!(
                                concat!($display, " source/job fixture operation failed: {:?}"),
                                error
                            )
                        });
                assert_eq!(overflow.termination, JobTermination::OutputLimitExceeded);
                assert!(!overflow.successful());
            }
        }
    };
}
