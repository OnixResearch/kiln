//! Cron expression parsing and compilation.

const MAX_BIT_POSITIONS: usize = 64;
pub(super) const DAY_OF_MONTH: usize = 2;
pub(super) const DAY_OF_WEEK: usize = 4;

#[derive(Clone, Copy)]
pub(super) struct Field {
    pub(super) name: &'static str,
    pub(super) min: u8,
    pub(super) max: u8,
    pub(super) names: &'static [&'static str],
}

const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];
const WEEKDAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
const FIELDS: [Field; 5] = [
    Field {
        name: "minute",
        min: 0,
        max: 59,
        names: &[],
    },
    Field {
        name: "hour",
        min: 0,
        max: 23,
        names: &[],
    },
    Field {
        name: "day of month",
        min: 1,
        max: 31,
        names: &[],
    },
    Field {
        name: "month",
        min: 1,
        max: 12,
        names: &MONTHS,
    },
    // 7 is an alias of Sunday (0).
    Field {
        name: "day of week",
        min: 0,
        max: 7,
        names: &WEEKDAYS,
    },
];

/// One parsed field: the value bitset, whether it starts with `*`, and its
/// rendering with every `H` resolved.
struct ParsedField {
    bits: u64,
    is_star: bool,
    resolved: String,
}

fn field_value(field: &Field, text: &str) -> Result<u8, super::ScheduleError> {
    if let Some(position) = field
        .names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(text))
    {
        return u8::try_from(position)
            .map(|position| position.saturating_add(field.min))
            .or_else(|_| super::fail("schedule_syntax", "name index overflow"));
    }
    let parsed: u8 = text.parse().or_else(|_| {
        super::fail(
            "schedule_syntax",
            format!("{} value {text} is invalid", field.name),
        )
    })?;
    if !(field.min..=field.max).contains(&parsed) {
        return super::fail(
            "schedule_syntax",
            format!(
                "{} value {parsed} is outside {}-{}",
                field.name, field.min, field.max
            ),
        );
    }
    Ok(parsed)
}

pub(super) fn field_range(field: &Field, text: &str) -> Result<(u8, u8), super::ScheduleError> {
    match text.split_once('-') {
        Some((low, high)) => {
            let (low, high) = (field_value(field, low)?, field_value(field, high)?);
            if low > high {
                return super::fail(
                    "schedule_syntax",
                    format!("{} range {text} is reversed", field.name),
                );
            }
            Ok((low, high))
        }
        None => {
            let single = field_value(field, text)?;
            Ok((single, single))
        }
    }
}

fn field_step(field: &Field, text: Option<&str>) -> Result<Option<u8>, super::ScheduleError> {
    text.map(|text| {
        let step: u8 = text.parse().or_else(|_| {
            super::fail(
                "schedule_syntax",
                format!("{} step {text} is invalid", field.name),
            )
        })?;
        if step == 0 || step > field.max.saturating_sub(field.min).saturating_add(1) {
            return super::fail(
                "schedule_syntax",
                format!("{} step {step} is outside its range", field.name),
            );
        }
        Ok(step)
    })
    .transpose()
}

fn resolve_item(
    field: &Field,
    index: usize,
    item: &str,
    item_index: usize,
    identity: &[&str],
) -> Result<(u8, u8, Option<u8>, String), super::ScheduleError> {
    let (base, step_text) = match item.split_once('/') {
        Some((base, step)) => (base, Some(step)),
        None => (item, None),
    };
    let step = field_step(field, step_text)?;
    let (low, high, rendered) = if let Some(hashed_range) = base.strip_prefix('H') {
        let seed = super::spread::hashed(identity, index, item_index)?;
        super::spread::resolve_hashed(field, index, hashed_range, step, seed)?
    } else if base == "*" {
        let high = if index == DAY_OF_WEEK { 6 } else { field.max };
        (field.min, high, item.to_string())
    } else if step.is_some() && !base.contains('-') {
        // `N/S` runs from N to the field maximum.
        (field_value(field, base)?, field.max, item.to_string())
    } else {
        let (low, high) = field_range(field, base)?;
        (low, high, item.to_string())
    };
    Ok((low, high, step, rendered))
}

fn range_bits(index: usize, low: u8, high: u8, step: Option<u8>) -> u64 {
    let mut bits = 0_u64;
    let mut current = low;
    for _ in 0..=MAX_BIT_POSITIONS {
        let mapped = if index == DAY_OF_WEEK && current == 7 {
            0
        } else {
            current
        };
        bits |= 1_u64 << mapped;
        let Some(next) = current.checked_add(step.unwrap_or(1)) else {
            break;
        };
        if next > high || (step.is_none() && high == low) {
            break;
        }
        current = next;
    }
    bits
}

fn parse_field(
    index: usize,
    text: &str,
    identity: &[&str],
) -> Result<ParsedField, super::ScheduleError> {
    let field = FIELDS
        .get(index)
        .copied()
        .ok_or_else(|| super::ScheduleError {
            code: "schedule_syntax",
            message: "field index".into(),
        })?;
    let items: Vec<&str> = text.split(',').collect();
    if items.len() > super::MAX_CRON_ITEMS {
        return super::fail(
            "schedule_syntax",
            format!(
                "{} has more than {} items",
                field.name,
                super::MAX_CRON_ITEMS
            ),
        );
    }
    let mut bits = 0_u64;
    let mut resolved = Vec::with_capacity(items.len());
    for (item_index, item) in items.iter().enumerate() {
        let (low, high, step, rendered) = resolve_item(&field, index, item, item_index, identity)?;
        bits |= range_bits(index, low, high, step);
        resolved.push(rendered);
    }
    Ok(ParsedField {
        bits,
        is_star: text.starts_with('*'),
        resolved: resolved.join(","),
    })
}

// r[impl kiln.schedules.cron]
// r[impl kiln.schedules.hash]
/// Compile an entry. `identity` names the owning project and schedule (for
/// example `[project_id, schedule_id]`); `H` depends on nothing else.
pub fn compile(
    spec: &super::CronSchedule,
    identity: &[&str],
) -> Result<super::Cron, super::ScheduleError> {
    if spec.expression.is_empty()
        || spec.expression.len() > super::MAX_CRON_BYTES
        || !spec.expression.is_ascii()
        || spec.expression.chars().any(|c| c.is_ascii_control())
    {
        return super::fail(
            "schedule_syntax",
            "expression must be 1..=256 printable ASCII bytes",
        );
    }
    let fields: Vec<&str> = spec.expression.split_ascii_whitespace().collect();
    if fields.len() != FIELDS.len() {
        return super::fail(
            "schedule_syntax",
            "expression needs exactly five fields: minute hour day-of-month month day-of-week",
        );
    }
    let zone = super::time_zone(&spec.timezone)?;
    let mut parsed = Vec::with_capacity(FIELDS.len());
    for (index, text) in fields.iter().enumerate() {
        parsed.push(parse_field(index, text, identity)?);
    }
    let [minute, hour, day, month, weekday] =
        <[ParsedField; 5]>::try_from(parsed).map_err(|_| super::ScheduleError {
            code: "schedule_syntax",
            message: "field count mismatch".into(),
        })?;
    let resolved = [
        minute.resolved.as_str(),
        hour.resolved.as_str(),
        day.resolved.as_str(),
        month.resolved.as_str(),
        weekday.resolved.as_str(),
    ]
    .join(" ");
    Ok(super::eval::Cron::new(
        super::eval::CronFields {
            minutes: minute.bits,
            hours: hour.bits,
            days: day.bits,
            months: month.bits,
            weekdays: weekday.bits,
            is_day_star: day.is_star,
            is_weekday_star: weekday.is_star,
        },
        zone,
        resolved,
    ))
}
