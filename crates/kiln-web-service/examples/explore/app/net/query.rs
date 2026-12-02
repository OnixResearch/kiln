//! Query parameter parsers for SSE channels, fleet event cursors, and claims filters.

#[derive(Clone, Copy)]
pub(crate) struct EventChannels {
    pub(crate) is_ci: bool,
    pub(crate) is_fleet: bool,
    pub(crate) is_cairn: bool,
    pub(crate) is_attention: bool,
}

impl EventChannels {
    pub(crate) const fn all() -> Self {
        Self {
            is_ci: true,
            is_fleet: true,
            is_cairn: true,
            is_attention: true,
        }
    }

    const fn none() -> Self {
        Self {
            is_ci: false,
            is_fleet: false,
            is_cairn: false,
            is_attention: false,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ClaimsInclude {
    pub(crate) is_foreign: bool,
    pub(crate) is_expired: bool,
}

impl ClaimsInclude {
    pub(crate) const fn none() -> Self {
        Self {
            is_foreign: false,
            is_expired: false,
        }
    }

    pub(crate) const fn all() -> Self {
        Self {
            is_foreign: true,
            is_expired: true,
        }
    }
}

pub(crate) fn parse_events_channels(target: &str) -> std::result::Result<EventChannels, ()> {
    let Some((_, raw)) = target.split_once('?') else {
        return Ok(EventChannels::all());
    };
    let value = raw.strip_prefix("channels=").ok_or(())?;
    if value.is_empty() || value.contains('&') {
        return Err(());
    }
    let mut channels = EventChannels::none();
    for item in value.split(',') {
        match item {
            "ci" => channels.is_ci = true,
            "fleet" => channels.is_fleet = true,
            "cairn" => channels.is_cairn = true,
            "attention" => channels.is_attention = true,
            _ => return Err(()),
        }
    }
    Ok(channels)
}

pub(crate) fn parse_fleet_event_after(target: &str) -> std::result::Result<Option<String>, ()> {
    let Some((_, raw)) = target.split_once('?') else {
        return Ok(None);
    };
    let mut after = None;
    for pair in raw.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').ok_or(())?;
        if name != "after" || after.is_some() || !crate::app::is_hex64(value) {
            return Err(());
        }
        after = Some(value.to_owned());
    }
    Ok(after)
}

pub(crate) fn parse_claims_include(target: &str) -> std::result::Result<ClaimsInclude, ()> {
    let Some((_, raw)) = target.split_once('?') else {
        return Ok(ClaimsInclude::none());
    };
    let (key, value) = raw.split_once('=').ok_or(())?;
    if key != "include" || value.is_empty() || value.contains('&') {
        return Err(());
    }
    let mut include = ClaimsInclude::none();
    for token in value.split(',') {
        match token {
            "foreign" if !include.is_foreign => include.is_foreign = true,
            "expired" if !include.is_expired => include.is_expired = true,
            _ => return Err(()),
        }
    }
    Ok(include)
}
