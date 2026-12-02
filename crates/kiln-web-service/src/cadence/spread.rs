//! Deterministic `H` hash spreading for cron fields.

const HASH_DOMAIN: &[u8] = b"kiln.schedule.hash.v1";
/// `H` in day of month spans 1-28, so the value exists in every month.
const HASHED_DAY_OF_MONTH_MAX: u8 = 28;

fn usize_to_u64(value: usize) -> Result<u64, super::ScheduleError> {
    u64::try_from(value).map_err(|_| super::ScheduleError {
        code: "schedule_syntax",
        message: "length overflow".into(),
    })
}

/// The deterministic `H` source: BLAKE3 over a domain, the length-prefixed
/// identity parts, and the field and item position.
pub(super) fn hashed(
    identity: &[&str],
    field: usize,
    item: usize,
) -> Result<u64, super::ScheduleError> {
    let mut hasher = blake3::Hasher::new();
    let mut update_part = |bytes: &[u8]| -> Result<(), super::ScheduleError> {
        hasher.update(&usize_to_u64(bytes.len())?.to_le_bytes());
        hasher.update(bytes);
        Ok(())
    };
    update_part(HASH_DOMAIN)?;
    for value in identity {
        update_part(value.as_bytes())?;
    }
    update_part(&usize_to_u64(field)?.to_le_bytes())?;
    update_part(&usize_to_u64(item)?.to_le_bytes())?;
    let digest = hasher.finalize();
    let [b0, b1, b2, b3, b4, b5, b6, b7, ..] = *digest.as_bytes();
    Ok(u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]))
}

pub(super) fn resolve_hashed(
    field: &super::syntax::Field,
    index: usize,
    hashed_range: &str,
    step: Option<u8>,
    seed: u64,
) -> Result<(u8, u8, String), super::ScheduleError> {
    let hash_max = if index == super::syntax::DAY_OF_MONTH {
        HASHED_DAY_OF_MONTH_MAX
    } else if index == super::syntax::DAY_OF_WEEK {
        6
    } else {
        field.max
    };
    let (low, high) = if hashed_range.is_empty() {
        (field.min, hash_max)
    } else {
        let inner = hashed_range
            .strip_prefix('(')
            .and_then(|v| v.strip_suffix(')'))
            .ok_or_else(|| super::ScheduleError {
                code: "schedule_syntax",
                message: format!("{} hashed range must be H(a-b)", field.name),
            })?;
        let (low, high) = super::syntax::field_range(field, inner)?;
        if !inner.contains('-') {
            return super::fail(
                "schedule_syntax",
                format!("{} hashed range must be H(a-b)", field.name),
            );
        }
        (low, high)
    };
    let span = u64::from(high.saturating_sub(low)).saturating_add(1);
    match step {
        None => {
            let rem = seed.checked_rem(span).ok_or_else(|| super::ScheduleError {
                code: "schedule_syntax",
                message: "hashed span zero".into(),
            })?;
            let offset = u8::try_from(rem).map_err(|_| super::ScheduleError {
                code: "schedule_syntax",
                message: "hashed offset overflow".into(),
            })?;
            let chosen = low
                .checked_add(offset)
                .ok_or_else(|| super::ScheduleError {
                    code: "schedule_syntax",
                    message: "hashed value overflow".into(),
                })?;
            Ok((chosen, chosen, chosen.to_string()))
        }
        Some(step) => {
            let rem = seed
                .checked_rem(u64::from(step))
                .ok_or_else(|| super::ScheduleError {
                    code: "schedule_syntax",
                    message: "hashed step zero".into(),
                })?;
            let offset = u8::try_from(rem).map_err(|_| super::ScheduleError {
                code: "schedule_syntax",
                message: "hashed offset overflow".into(),
            })?;
            let start = low.saturating_add(offset).min(high);
            Ok((start, high, format!("{start}-{high}/{step}")))
        }
    }
}
