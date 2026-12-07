//! Disposable preview server preparation from retained canonical Build nodes.

struct ReadyBuild {
    project: String,
    repository: String,
    revision: String,
    plan: kiln_ci_core::build::BuildEffectPlan,
    observation: kiln_ci_core::build::BuildEvaluationObservation,
    product_paths: std::collections::BTreeMap<String, String>,
}

#[derive(Debug)]
pub struct PreviewServerSpec<'a> {
    pub run_id: &'a str,
    pub node_id: &'a str,
    pub selection: crate::preview::PreviewSelection,
    pub bundle: crate::preview::engine::EngineBundle,
    pub scratch: &'a std::path::Path,
}

impl crate::engine::Engine {
    /// Prepare a disposable preview from the exact product observation retained
    /// by the successful canonical Build node. No build is dispatched here.
    pub fn prepare_preview_server(
        &self,
        spec: PreviewServerSpec<'_>,
        nix: &crate::preview::nix::NativeNix,
    ) -> Result<crate::preview::service::PreviewServer, String> {
        let PreviewServerSpec {
            run_id,
            node_id,
            selection,
            bundle,
            scratch,
        } = spec;
        let ready = load_ready_build(self, run_id, node_id)?;
        let binding = make_preview_binding(run_id, &ready, &selection)?;
        let request = crate::preview::produce(
            crate::preview::PreviewProduction {
                plan: ready.plan,
                observation: ready.observation,
                current: binding.clone(),
                selection: selection.clone(),
            },
            &bundle,
            nix,
            scratch,
            crate::preview::service::now()?,
        )?;
        crate::preview::service::PreviewServer::prepare(
            request, &binding, &selection, bundle, nix, scratch,
        )
    }
}

fn load_ready_build(
    service: &crate::engine::Engine,
    run_id: &str,
    node_id: &str,
) -> Result<ReadyBuild, String> {
    let run = service
        .state
        .runs
        .get(run_id)
        .ok_or("preview_run_missing")?;
    service.validate_canonical_nix_build_record(run_id, run)?;
    let workflow = run
        .observation
        .as_ref()
        .ok_or("preview_workflow_observation_missing")?;
    let evidence = run.preview_build.as_ref().ok_or("preview_build_missing")?;
    let node = run
        .plan
        .nodes
        .iter()
        .find(|node| node.id.as_str() == node_id)
        .ok_or("preview_build_node_missing")?;
    let observed_node = workflow
        .nodes
        .iter()
        .find(|observed| observed.node_id == node.id);
    let observation = evidence
        .observation
        .as_ref()
        .ok_or("preview_build_observation_missing")?;
    let is_completed_node = observed_node.is_some_and(|observed| {
        observed.terminal
            && observed.successful
            && observed.state == kiln_ci_core::workflow::WorkflowNodeState::Completed
    });
    if evidence.node_id != node.id
        || node.effect_class != kiln_ci_core::workflow::WorkflowEffectClass::Build
        || !is_completed_node
        || evidence.plan.candidate_id != workflow.candidate_id
        || evidence.plan.attempt_id != workflow.attempt_id
        || evidence.plan.pipeline_revision.as_str() != workflow.pipeline_revision_id.as_str()
    {
        return Err("preview_build_not_bound_to_successful_exact_node".into());
    }
    let (_, is_successful) = service
        .review_ci_outcome(run_id)
        .ok_or("preview_run_missing")?;
    if !is_successful {
        return Err("preview_run_not_current_successful_ci".into());
    }
    Ok(ReadyBuild {
        project: run.project_id.clone(),
        repository: run.source.repository.native_id.as_str().to_owned(),
        revision: run.source.exact_revision.native_id.as_str().to_owned(),
        plan: evidence.plan.clone(),
        observation: observation.clone(),
        product_paths: evidence.product_paths.clone(),
    })
}

fn make_preview_binding(
    run_id: &str,
    ready: &ReadyBuild,
    selection: &crate::preview::PreviewSelection,
) -> Result<kiln_ci_core::preview::PreviewBinding, String> {
    let product_name = ready
        .product_paths
        .iter()
        .find(|(_, path)| path.as_str() == selection.root_path)
        .map(|(name, _)| name.as_str())
        .ok_or("preview_root_not_a_retained_product")?;
    if !ready
        .plan
        .required_products
        .iter()
        .any(|name| name.as_str() == product_name)
    {
        return Err("preview_product_not_required_by_build".into());
    }
    let product = ready
        .observation
        .products
        .iter()
        .find(|product| product.name.as_str() == product_name)
        .ok_or("preview_product_missing")?;
    Ok(kiln_ci_core::preview::PreviewBinding {
        project: ready.project.clone(),
        repository: ready.repository.clone(),
        revision: ready.revision.clone(),
        run_id: kiln_types::RunId::new(run_id).map_err(|_| "preview_run_invalid")?,
        attempt_id: ready.plan.attempt_id.clone(),
        candidate_id: ready.plan.candidate_id.clone(),
        build_receipt: ready
            .observation
            .receipt_identity
            .clone()
            .ok_or("preview_build_receipt_missing")?,
        product: product.name.clone(),
        artifact_identity: product.artifact_identity.clone(),
        store_identity: product.store_identity.clone(),
    })
}
