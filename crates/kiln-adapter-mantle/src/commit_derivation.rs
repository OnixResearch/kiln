//! Purely-functional commit-derivation recording, receipt verification,
//! intent-preserving rebase replay planning, and BLAKE3 `tree_id` early-cutoff
//! short-circuiting for Mantle VCS (`mantle.vcs.commit-derivation.v1`).
//!
//! Delegates to the shared pure-core implementation in
//! [`kiln_ci_core::commit_derivation`].

pub use kiln_ci_core::commit_derivation::{
    BLAKE3_HEX_LEN, COMMIT_DERIVATION_DRV_DOMAIN, COMMIT_DERIVATION_RECEIPT_DOMAIN,
    COMMIT_DERIVATION_SCHEMA, CommitDerivationError, CommitDerivationIndex, CommitDerivationInput,
    CommitDerivationMode, CommitDerivationReceipt, CommitDerivationRecord, DerivationRebasePlan,
    FodInferenceProvenance, MAX_DERIVATION_PARENTS, MAX_KNOWN_TREE_INDEX_ENTRIES,
    MAX_REBASE_CHAIN_STEPS, MAX_SAMPLER_PARAMS_BYTES, RebasePolicy, RebaseReplayStep,
    RebaseStepDisposition, execute_derivation_rebase, is_canonical_blake3_hex,
    plan_derivation_rebase, verify_replayed_tree_id,
};

#[cfg(test)]
mod tests {
    use kiln_ci_core::commit_derivation::compute_receipt_digest;

    use super::*;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(BLAKE3_HEX_LEN)
    }

    fn hermetic_record(
        parent: &str,
        recipe: &str,
        tool: &str,
        tree: &str,
    ) -> CommitDerivationRecord {
        CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![parent.to_owned()],
                mode: CommitDerivationMode::HermeticRecipe,
                recipe_digest: recipe.to_owned(),
                tool_closure_digest: tool.to_owned(),
                expected_tree_id: None,
                fod_provenance: None,
            },
            tree.to_owned(),
        )
        .unwrap_or_else(|_| unreachable!())
    }

    // r[verify derive.vcs.schema]
    // r[verify derive.vcs.verify]
    #[test]
    fn record_and_receipt_round_trip_deterministically() {
        let rec = hermetic_record(&hex('1'), &hex('2'), &hex('3'), &hex('4'));
        assert!(rec.validate().is_ok());

        let receipt = CommitDerivationReceipt::emit(&rec).unwrap_or_else(|_| unreachable!());
        assert!(receipt.verify(&rec).is_ok());
        assert!(verify_replayed_tree_id(&rec, &hex('4')).is_ok());

        let rec2 = hermetic_record(&hex('1'), &hex('2'), &hex('3'), &hex('4'));
        assert_eq!(rec.drv_id, rec2.drv_id);
        assert_eq!(
            CommitDerivationReceipt::emit(&rec2).unwrap_or_else(|_| unreachable!()),
            receipt
        );
    }

    // r[verify derive.vcs.verify]
    #[test]
    fn tampered_tree_id_receipt_and_replayed_tree_fail_closed() {
        let rec = hermetic_record(&hex('1'), &hex('2'), &hex('3'), &hex('4'));
        let mut tampered_receipt =
            CommitDerivationReceipt::emit(&rec).unwrap_or_else(|_| unreachable!());
        tampered_receipt.tree_id = hex('f');
        assert!(matches!(
            tampered_receipt.verify(&rec),
            Err(CommitDerivationError::TamperedReceipt { .. })
        ));

        // Even if an attacker re-signs/recomputes receipt_digest with a forged tree_id,
        // verification against the record fails closed with TamperedTreeId.
        let forged_digest = compute_receipt_digest(
            &rec.drv_id,
            &hex('f'),
            rec.mode,
            &rec.recipe_digest,
            &rec.tool_closure_digest,
            rec.expected_tree_id.as_deref(),
        )
        .unwrap_or_else(|_| unreachable!());
        tampered_receipt.receipt_digest = forged_digest;
        assert!(matches!(
            tampered_receipt.verify(&rec),
            Err(CommitDerivationError::TamperedTreeId { .. })
        ));

        assert!(matches!(
            verify_replayed_tree_id(&rec, &hex('e')),
            Err(CommitDerivationError::TamperedTreeId { .. })
        ));
    }

    // r[verify derive.vcs.fod]
    #[test]
    fn unpinned_or_mismatched_fod_output_fails_closed() {
        let unpinned = CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![hex('1')],
                mode: CommitDerivationMode::FodInference,
                recipe_digest: hex('2'),
                tool_closure_digest: hex('3'),
                expected_tree_id: None,
                fod_provenance: None,
            },
            hex('4'),
        );
        assert_eq!(unpinned, Err(CommitDerivationError::UnpinnedFodOutput));

        let mismatched = CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![hex('1')],
                mode: CommitDerivationMode::FodInference,
                recipe_digest: hex('2'),
                tool_closure_digest: hex('3'),
                expected_tree_id: Some(hex('9')),
                fod_provenance: Some(FodInferenceProvenance {
                    prompt_digest: hex('a'),
                    model_weights_blake3: hex('b'),
                    sampler_params: "temp=0.0,top_p=1.0".to_owned(),
                    seed: 42,
                }),
            },
            hex('4'),
        );
        assert!(matches!(
            mismatched,
            Err(CommitDerivationError::ExpectedTreeIdMismatch { .. })
        ));

        // Uppercase hex is rejected fail-closed.
        let uppercase = CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![hex('A')],
                mode: CommitDerivationMode::HermeticRecipe,
                recipe_digest: hex('2'),
                tool_closure_digest: hex('3'),
                expected_tree_id: None,
                fod_provenance: None,
            },
            hex('4'),
        );
        assert!(matches!(
            uppercase,
            Err(CommitDerivationError::InvalidDigest { .. })
        ));
    }

    // r[verify derive.vcs.rebase_replay]
    // r[verify derive.vcs.early_cutoff]
    #[test]
    fn rebase_replay_short_circuits_downstream_when_step_converges_to_known_tree_id() {
        let old_base = hex('0');
        let new_base = hex('a');
        let d0 = hermetic_record(&old_base, &hex('1'), &hex('9'), &hex('2'));
        let d1 = hermetic_record(&d0.tree_id, &hex('3'), &hex('9'), &hex('4'));
        let d2 = hermetic_record(&d1.tree_id, &hex('5'), &hex('9'), &hex('6'));

        let mut index = CommitDerivationIndex::new();
        assert!(index.insert_record(&d0).is_ok());
        assert!(index.insert_record(&d1).is_ok());
        assert!(index.insert_record(&d2).is_ok());

        let stack = vec![d0.clone(), d1.clone(), d2.clone()];
        let mut invoked_steps = Vec::new();
        let (plan, materialized) = execute_derivation_rebase(
            &stack,
            &new_base,
            &mut index,
            RebasePolicy::default(),
            |rec, _parents, _new_drv| {
                invoked_steps.push(rec.drv_id.clone());
                // Replaying D0 on new_base converges to D0's original tree_id!
                Ok(d0.tree_id.clone())
            },
        )
        .unwrap_or_else(|_| unreachable!());

        // Only D0 was replayed; D1 and D2 were short-circuited without invoking replay_fn.
        assert_eq!(invoked_steps, vec![d0.drv_id.clone()]);
        assert_eq!(plan.replayed_count, 1);
        assert_eq!(plan.short_circuited_count, 2);
        assert_eq!(plan.cutoff_step_index, Some(1));
        assert_eq!(plan.final_tree_id.as_deref(), Some(d2.tree_id.as_str()));
        assert_eq!(materialized.len(), 3);
        assert_eq!(
            materialized.get(2).map(|r| r.tree_id.as_str()),
            Some(d2.tree_id.as_str())
        );
    }

    // r[verify derive.vcs.rebase_replay]
    #[test]
    fn rebase_replays_all_steps_when_tree_id_diverges_and_rejects_equivocation() {
        let old_base = hex('0');
        let new_base = hex('b');
        let d0 = hermetic_record(&old_base, &hex('1'), &hex('9'), &hex('2'));
        let d1 = hermetic_record(&d0.tree_id, &hex('3'), &hex('9'), &hex('4'));

        let mut index = CommitDerivationIndex::new();
        assert!(index.insert_record(&d0).is_ok());
        assert!(index.insert_record(&d1).is_ok());

        let mut calls: usize = 0;
        let (plan, _) = execute_derivation_rebase(
            &[d0.clone(), d1],
            &new_base,
            &mut index,
            RebasePolicy::default(),
            |_rec, _parents, _new_drv| {
                calls = calls.saturating_add(1);
                if calls == 1 {
                    Ok(hex('c'))
                } else {
                    Ok(hex('d'))
                }
            },
        )
        .unwrap_or_else(|_| unreachable!());

        assert_eq!(calls, 2);
        assert_eq!(plan.replayed_count, 2);
        assert_eq!(plan.short_circuited_count, 0);
        assert_eq!(plan.cutoff_step_index, None);
        assert_eq!(plan.final_tree_id, Some(hex('d')));

        // Inserting a conflicting tree_id for an existing drv_id fails closed.
        assert!(matches!(
            index.insert_mapping(&d0.drv_id, &hex('f')),
            Err(CommitDerivationError::EquivocationDetected { .. })
        ));
    }
}
