//! Plan feedback command construction and mutation execution.

fn is_valid_plan_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= super::notes::MAX_PLAN_NAME_BYTES
        && !value.chars().any(char::is_control)
}

fn is_valid_plan_text(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= super::notes::MAX_PLAN_TEXT_BYTES
        && !value
            .chars()
            .any(|character| character.is_control() && character != '\n')
}

fn build_annotate_command(
    body: &super::notes::PlanFeedbackHttpBody,
    reviewer: &str,
) -> Result<kiln_core::implementation::PlanReviewCommand, super::super::AdmissionFailure> {
    let Some(step_id) = body.step_id.as_deref().filter(|id| is_valid_plan_name(id)) else {
        return Err((400, "plan_feedback_invalid"));
    };
    let note = match body.note_kind.as_deref().unwrap_or("comment") {
        "delete" => kiln_core::implementation::PlanNote::Delete,
        "replace" => {
            let Some(text) = body
                .comment
                .as_deref()
                .filter(|text| is_valid_plan_text(text))
            else {
                return Err((400, "plan_feedback_invalid"));
            };
            kiln_core::implementation::PlanNote::Replace {
                text: text.to_owned(),
            }
        }
        "comment" => {
            let Some(text) = body
                .comment
                .as_deref()
                .filter(|text| is_valid_plan_text(text))
            else {
                return Err((400, "plan_feedback_invalid"));
            };
            kiln_core::implementation::PlanNote::Comment {
                text: text.to_owned(),
            }
        }
        _ => return Err((400, "plan_feedback_invalid")),
    };
    let ann_id = match body.annotation_id.as_deref() {
        Some(id) if is_valid_plan_name(id) => id.to_owned(),
        Some(_) => return Err((400, "plan_feedback_invalid")),
        None => {
            let digest = blake3::hash(body.request_id.as_bytes()).to_hex();
            let prefix = digest.as_str().get(..16).unwrap_or(digest.as_str());
            format!("ann-{prefix}")
        }
    };
    Ok(kiln_core::implementation::PlanReviewCommand::Annotate {
        work: body.work_id.clone(),
        annotation: kiln_core::implementation::PlanAnnotation {
            id: ann_id,
            plan: body.plan_id.clone(),
            reviewer: reviewer.to_owned(),
            region: kiln_core::implementation::PlanRegion {
                step: step_id.to_owned(),
                span: body.span,
            },
            note,
            blocking: body.blocking.unwrap_or(false),
        },
    })
}

pub(super) fn build_feedback_command(
    body: &super::notes::PlanFeedbackHttpBody,
    reviewer: &str,
) -> Result<kiln_core::implementation::PlanReviewCommand, super::super::AdmissionFailure> {
    match body.action.as_deref().unwrap_or("annotate") {
        "resolve" => {
            let Some(annotation) = body
                .annotation_id
                .as_deref()
                .filter(|id| is_valid_plan_name(id))
            else {
                return Err((400, "plan_feedback_invalid"));
            };
            Ok(kiln_core::implementation::PlanReviewCommand::Resolve {
                work: body.work_id.clone(),
                resolution: kiln_core::implementation::PlanResolution {
                    annotation: annotation.to_owned(),
                    plan: body.plan_id.clone(),
                    reviewer: reviewer.to_owned(),
                },
            })
        }
        "annotate" => build_annotate_command(body, reviewer),
        _ => Err((400, "plan_feedback_invalid")),
    }
}

fn map_plan_feedback_error(err: &str) -> crate::engine::ApiResponse {
    let mapping = [
        (
            "implementation_plan_reviewer",
            403,
            "implementation_plan_reviewer",
        ),
        (
            "implementation_plan_annotation",
            400,
            "plan_feedback_invalid",
        ),
        (
            "implementation_plan_resolution",
            400,
            "plan_feedback_invalid",
        ),
        (
            "implementation_plan_review_disabled",
            409,
            "implementation_plan_review_disabled",
        ),
        (
            "implementation_plan_revision",
            409,
            "implementation_plan_revision",
        ),
        (
            "implementation_plan_missing",
            409,
            "implementation_plan_missing",
        ),
    ];
    for (needle, status, code) in mapping {
        if err.contains(needle) {
            return crate::server::error_response(status, code);
        }
    }
    crate::server::error_response(503, "implementation_work_unavailable")
}

pub(super) fn apply_plan_feedback(
    database: &std::path::Path,
    body: &super::notes::PlanFeedbackHttpBody,
    command: &kiln_core::implementation::PlanReviewCommand,
    context: &crate::server::Context<'_>,
) -> crate::engine::ApiResponse {
    let mut implementer = match kiln_implementer::Implementer::open(
        database,
        kiln_core::implementation::Enrollment {
            repositories: std::collections::BTreeSet::new(),
            actors: std::collections::BTreeSet::new(),
        },
    ) {
        Ok(implementer) => implementer,
        Err(_) => return crate::server::error_response(503, "implementation_work_unavailable"),
    };
    if let Err(err) = implementer.plan_review(command) {
        return map_plan_feedback_error(&err);
    }
    let Ok(feedback) = implementer.plan_feedback(&body.work_id) else {
        return crate::server::error_response(503, "implementation_work_unavailable");
    };
    let Ok(updated_work) = implementer.work() else {
        return crate::server::error_response(503, "implementation_work_unavailable");
    };
    let Some(updated_thread) = updated_work.plan_thread(&body.work_id) else {
        return crate::server::error_response(503, "implementation_work_unavailable");
    };
    let Some(updated_latest) = updated_thread.plans.last() else {
        return crate::server::error_response(503, "implementation_work_unavailable");
    };
    if let Some(hub) = context.events {
        hub.wake_watcher();
    }
    super::super::json_ok(super::notes::plan_feedback_payload(
        &super::notes::PlanFeedbackPayloadInput {
            work_id: &body.work_id,
            plan_id: &body.plan_id,
            latest: updated_latest,
            thread: updated_thread,
            feedback: &feedback,
            request_id: Some(&body.request_id),
        },
    ))
}
