//! Retained publication binding, bottom-up landing gate and prefix integration.

use alloc::string::ToString;

/// Admit the retained stack and pull requests of an admitted plan.
pub fn admit_stack_publication(
    plan: &super::model::StackPlan,
    publication: &super::model::StackPublication,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let is_in_repository = |reference: &crate::types::ExternalRef, kind: &str| {
        reference.provider_namespace.as_str() == "github"
            && reference.native_kind.as_str() == kind
            && reference
                .native_id
                .as_str()
                .strip_prefix(plan.repository.as_str())
                .and_then(|rest| rest.strip_prefix('#'))
                .is_some_and(|number| {
                    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                })
    };
    if publication.schema != super::model::STACK_PUBLICATION_SCHEMA
        || publication.stack != super::rules::stack_identity(plan)?
        || publication.pull_requests.len() != plan.layers.len()
        || !is_in_repository(&publication.provider_stack, "stack")
        || publication
            .pull_requests
            .iter()
            .enumerate()
            .any(|(index, pull)| {
                !is_in_repository(pull, "pull_request")
                    || publication
                        .pull_requests
                        .iter()
                        .take(index)
                        .any(|other| other == pull)
            })
    {
        return Err(refusal(
            "implementation_stack_publication",
            "stack.publication",
            "retained stack does not bind one pull request per layer of the admitted plan",
        ));
    }
    let mut bytes = alloc::vec::Vec::new();
    crate::push_str(&mut bytes, super::model::STACK_PUBLICATION_SCHEMA)?;
    crate::push_str(&mut bytes, publication.stack.as_str())?;
    crate::ship::release::push_external(&mut bytes, &publication.provider_stack)?;
    for pull in &publication.pull_requests {
        crate::ship::release::push_external(&mut bytes, pull)?;
    }
    crate::content_identity(&bytes)
}

/// Gate every layer from the bottom up. The lowest refused or unknown layer
/// decides for every layer above it; no layer's own gate is skipped.
// r[impl kiln.implementation.stack.gate]
// r[impl kiln.implementation.stack.gate.scenario.lower]
pub fn stack_gate(
    states: &[super::model::LayerState],
) -> crate::types::CoreResult<alloc::vec::Vec<super::model::LayerGate>> {
    if !(super::model::MIN_STACK_LAYERS..=super::model::MAX_STACK_LAYERS).contains(&states.len())
        || states.iter().any(|state| match state {
            super::model::LayerState::Refused { code }
            | super::model::LayerState::Unknown { code } => {
                code.is_empty()
                    || code.len() > super::model::MAX_STATE_CODE_BYTES
                    || code.chars().any(char::is_control)
            }
            super::model::LayerState::Ready | super::model::LayerState::Integrated => false,
        })
    {
        return Err(refusal(
            "implementation_stack_gate",
            "stack.states",
            "stack gate needs one bounded state per layer",
        ));
    }
    let mut lowest: Option<super::model::LayerGate> = None;
    let mut has_landed_below = true;
    let mut gates = alloc::vec::Vec::with_capacity(states.len());
    for (index, state) in states.iter().enumerate() {
        let layer = index
            .checked_add(1)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(layer_refusal)?;
        let own = match state {
            super::model::LayerState::Integrated if has_landed_below => {
                super::model::LayerGate::Integrated
            }
            super::model::LayerState::Integrated => super::model::LayerGate::Unknown {
                layer,
                code: super::model::OUT_OF_ORDER.to_string(),
            },
            super::model::LayerState::Ready => super::model::LayerGate::MayLand,
            super::model::LayerState::Refused { code } => super::model::LayerGate::Blocked {
                layer,
                code: code.clone(),
            },
            super::model::LayerState::Unknown { code } => super::model::LayerGate::Unknown {
                layer,
                code: code.clone(),
            },
        };
        has_landed_below &= *state == super::model::LayerState::Integrated;
        let gate = lowest.clone().unwrap_or(own);
        if lowest.is_none()
            && matches!(
                gate,
                super::model::LayerGate::Blocked { .. } | super::model::LayerGate::Unknown { .. }
            )
        {
            lowest = Some(gate.clone());
        }
        gates.push(gate);
    }
    Ok(gates)
}

/// Admit the recovered integration of an exact bottom prefix. Each layer's
/// merge has the planned candidate as second parent and its planned tree,
/// with the base, or the previous layer's merge, as first parent.
// r[impl kiln.implementation.stack.gate.scenario.integration]
pub fn admit_stack_integration(
    plan: &super::model::StackPlan,
    publication: &super::model::StackPublication,
    integration: &super::model::StackIntegration,
) -> crate::types::CoreResult<super::model::AdmittedStackIntegration> {
    admit_stack_publication(plan, publication)?;
    let integrated_layers = integration.layers.len();
    if integration.schema != super::model::STACK_INTEGRATION_SCHEMA
        || integration.stack != publication.stack
        || integrated_layers == 0
        || integrated_layers > plan.layers.len()
    {
        return Err(integration_refusal());
    }
    let mut first_parent = &plan.base;
    for (index, ((landed, layer), pull)) in integration
        .layers
        .iter()
        .zip(&plan.layers)
        .zip(&publication.pull_requests)
        .enumerate()
    {
        let position = index
            .checked_add(1)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(integration_refusal)?;
        if landed.position != position
            || &landed.pull_request != pull
            || landed.candidate != layer.candidate
            || landed.mapping.expected_base != *first_parent
            || landed.mapping.candidate_tree != layer.tree
            || landed.mapping.landed_tree != layer.tree
            || landed.merge_commit == layer.candidate
            || !is_commit_identity(&landed.merge_commit)
            || !is_git_ref(&landed.mapping.expected_base, "commit")
        {
            return Err(integration_refusal());
        }
        first_parent = &landed.merge_commit;
    }
    Ok(super::model::AdmittedStackIntegration {
        identity: encode_stack_integration(integration)?,
        integrated_layers,
        complete: integrated_layers == plan.layers.len(),
    })
}

fn encode_stack_integration(
    integration: &super::model::StackIntegration,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    crate::push_str(&mut bytes, super::model::STACK_INTEGRATION_SCHEMA)?;
    crate::push_str(&mut bytes, integration.stack.as_str())?;
    for landed in &integration.layers {
        bytes.extend_from_slice(&landed.position.to_be_bytes());
        for reference in [
            &landed.pull_request,
            &landed.candidate,
            &landed.merge_commit,
            &landed.mapping.expected_base,
            &landed.mapping.candidate_tree,
            &landed.mapping.landed_tree,
        ] {
            crate::ship::release::push_external(&mut bytes, reference)?;
        }
    }
    crate::content_identity(&bytes)
}

pub(super) fn layer_refusal() -> crate::types::Diagnostic {
    refusal(
        "implementation_stack_layer",
        "stack.layers",
        "stack layer does not bind its exact verified candidate, parent and branch chain",
    )
}

fn integration_refusal() -> crate::types::Diagnostic {
    refusal(
        "implementation_stack_integration",
        "stack.integration",
        "recovered merges are not the exact planned layers landed from the bottom",
    )
}

pub(super) fn is_git_ref(reference: &crate::types::ExternalRef, kind: &str) -> bool {
    reference.provider_namespace.as_str() == "git" && reference.native_kind.as_str() == kind
}

fn is_commit_identity(reference: &crate::types::ExternalRef) -> bool {
    let id = reference.native_id.as_str();
    is_git_ref(reference, "commit")
        && matches!(id.len(), 40 | 64)
        && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}
