use serde_json::{Value, json};

pub(super) fn redact_value(value: &mut Value, secrets: &[String]) {
    match value {
        Value::String(text) => {
            for secret in secrets {
                if !secret.is_empty() {
                    *text = text.replace(secret, "[REDACTED]");
                }
            }
        }
        Value::Array(rows) => {
            for row in rows {
                redact_value(row, secrets);
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                redact_value(field, secrets);
            }
        }
        _ => {}
    }
}

pub(crate) fn infrastructure_failure_state(
    cancel_requested: bool,
    cleaned: bool,
) -> (&'static str, bool) {
    if !cleaned {
        ("unknown", false)
    } else if cancel_requested {
        ("cancelled", true)
    } else {
        ("failed", false)
    }
}
pub(crate) struct StepObservation {
    pub(crate) success: bool,
    pub(crate) cancelled: bool,
    pub(crate) cleaned: bool,
    pub(crate) value: Value,
}
/// Backend-independent facts about one finished step process.
pub(crate) struct ProcessFacts<'a> {
    pub(crate) name: &'a str,
    pub(crate) exited: bool,
    pub(crate) timed_out: bool,
    pub(crate) cancelled: bool,
    pub(crate) exit_code: Option<i32>,
    pub(crate) signal: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) stdout_truncated: bool,
    pub(crate) stderr_truncated: bool,
    pub(crate) elapsed_ms: u64,
    pub(crate) cleaned: bool,
}
// r[impl kiln.hosted.microvm.equivalence]
/// The one step-receipt mapping shared by every backend. `extra_success` lets
/// a backend add its own completion evidence (the QEMU guest result marker).
pub(crate) fn step_observation(
    facts: ProcessFacts<'_>,
    extra_success: bool,
    guest: Option<Value>,
) -> StepObservation {
    let success = facts.exited
        && facts.exit_code == Some(0)
        && !facts.stdout_truncated
        && !facts.stderr_truncated
        && extra_success;
    let state = if !facts.cleaned {
        "unknown"
    } else if facts.cancelled {
        "cancelled"
    } else if facts.timed_out {
        "timed_out"
    } else if success {
        "succeeded"
    } else {
        "failed"
    };
    StepObservation {
        success,
        cancelled: facts.cancelled,
        cleaned: facts.cleaned,
        value: json!({"name":facts.name,"state":state,"exit_code":facts.exit_code,"signal":facts.signal,"elapsed_ms":facts.elapsed_ms,"stdout":facts.stdout,"stderr":facts.stderr,"stdout_truncated":facts.stdout_truncated,"stderr_truncated":facts.stderr_truncated,"cleaned":facts.cleaned,"guest":guest}),
    }
}
/// Fold one step observation into the job state. Returns false to stop the job.
pub(super) fn absorb(
    observation: Result<StepObservation, String>,
    state: &mut &'static str,
    cleanup: &mut bool,
    output_budget: &mut usize,
    redactions: &[String],
    steps: &mut Vec<Value>,
) -> bool {
    match observation {
        Ok(mut observation) => {
            *cleanup &= observation.cleaned;
            if !observation.cleaned {
                *state = "unknown";
            } else if observation.cancelled {
                *state = "cancelled";
            } else if !observation.success {
                *state = "failed";
            }
            redact_value(&mut observation.value, redactions);
            *output_budget = output_budget.saturating_sub(observation.value.to_string().len());
            steps.push(observation.value);
        }
        Err(error) => {
            *state = "unknown";
            *cleanup = false;
            steps.push(json!({"state":"unknown","reason":error}));
        }
    }
    *state == "succeeded"
}
// r[impl kiln.hosted.microvm.equivalence]
// r[impl kiln.hosted.microvm.equivalence.scenario.host]
/// BLAKE3 identity of the backend-independent outcome: pipeline, overall and
/// per-job states, and each step's name, state, exit code and stdout. Timing,
/// cleanup, stderr (the namespace launcher writes its own diagnostics there),
/// signals and backend observations are excluded.
pub(crate) fn canonical_outcome(receipt: &Value) -> Result<String, String> {
    let field = |value: &Value, key: &str| value.get(key).cloned().unwrap_or(Value::Null);
    let jobs: Vec<Value> = receipt
        .get("jobs")
        .and_then(Value::as_array)
        .ok_or("execution receipt has no jobs")?
        .iter()
        .map(|job| {
            let steps: Vec<Value> = job
                .get("steps")
                .and_then(Value::as_array)
                .map(|steps| {
                    steps
                        .iter()
                        .map(|step| {
                            json!({"name":field(step,"name"),"state":field(step,"state"),"exit_code":field(step,"exit_code"),"stdout":field(step,"stdout"),"stdout_truncated":field(step,"stdout_truncated")})
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({"job":field(job,"job"),"state":field(job,"state"),"steps":steps})
        })
        .collect();
    crate::identity(
        &json!({"schema":"kiln.hosted.canonical-outcome.v1","pipeline":field(receipt,"pipeline"),"state":field(receipt,"state"),"jobs":jobs}),
    )
}
