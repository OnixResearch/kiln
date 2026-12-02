use alloc::string::ToString;

/// The exact provider program and state root of an attempt's first launch.
///
/// Recorded in the same transaction as the transport intent, so the launch
/// that won the intent is the only one recovery may use. Its encoding is
/// shared with binaries that predate [`TransportRequests`], so the request
/// the launch sent is never stored here.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransportLaunch {
    pub lattice_program: alloc::string::String,
    pub executable_blake3: crate::types::ContentId,
    pub state_directory: alloc::string::String,
}

/// One frozen request file: its absolute path and the BLAKE3 of its bytes.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenRequest {
    pub path: alloc::string::String,
    pub blake3: crate::types::ContentId,
}

/// The request file one recorded launch sent.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordedRequest {
    launch: TransportLaunch,
    request: FrozenRequest,
}

/// The request files recorded launches sent, kept under their own
/// implementation-state kind so that [`TransportLaunches`] stays readable by
/// binaries that predate them. Written in the same transaction as the
/// transport intent and its launch.
///
/// A record is consulted only while its attempt's transport intent exists and
/// the same launch is recorded. A launch with no record (recorded by an
/// earlier binary) sent the admitted request unchanged.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransportRequests {
    #[serde(default = "crate::defaults::map")]
    requests: alloc::collections::BTreeMap<alloc::string::String, RecordedRequest>,
}

impl TransportRequests {
    /// After [`TransportLaunches::start`]: a fresh intent that recorded
    /// `launch` records the request it sends, replacing any record an earlier
    /// intent left; a fresh intent without both forgets it. An existing
    /// intent keeps its record.
    pub fn record(
        &mut self,
        identity: &crate::types::ContentId,
        start: &TransportStart,
        launch: Option<&TransportLaunch>,
        request: Option<&FrozenRequest>,
    ) {
        if start.is_recovery() {
            return;
        }
        match (launch, request) {
            (Some(launch), Some(request)) => {
                self.requests.insert(
                    identity.as_str().to_string(),
                    RecordedRequest {
                        launch: launch.clone(),
                        request: request.clone(),
                    },
                );
            }
            _ => {
                self.requests.remove(identity.as_str());
            }
        }
    }

    /// The request `launch` sent, while the attempt's transport intent
    /// exists (`started`) and the record belongs to that exact launch.
    #[must_use]
    pub fn recall(
        &self,
        identity: &crate::types::ContentId,
        launch: Option<&TransportLaunch>,
        started: bool,
    ) -> Option<FrozenRequest> {
        let record = self.requests.get(identity.as_str())?;
        (started && launch == Some(&record.launch)).then(|| record.request.clone())
    }

    /// Remove the record when the attempt's transport intent is settled.
    pub fn remove(&mut self, identity: &crate::types::ContentId) {
        self.requests.remove(identity.as_str());
    }
}

/// What persisting the transport intent established.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransportStart {
    /// This call persisted the intent (and its launch, when given).
    Fresh,
    /// An intent already existed: recovery is mandatory and must use the
    /// recorded launch, which is `None` for an intent persisted before
    /// launches were recorded or without one.
    Recover(Option<TransportLaunch>),
}

impl TransportStart {
    #[must_use]
    pub const fn is_recovery(&self) -> bool {
        matches!(self, Self::Recover(_))
    }
}

/// Recorded first launches, kept apart from [`super::AttemptLedger`] so that a
/// binary which reads and re-saves the attempt ledger without knowing about
/// launches can never erase one.
///
/// A record is consulted only while its attempt's transport intent exists, so
/// a record left behind after another writer cleared the intent is inert.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransportLaunches {
    #[serde(default = "crate::defaults::map")]
    launches: alloc::collections::BTreeMap<alloc::string::String, TransportLaunch>,
}

impl TransportLaunches {
    /// Combine the attempt ledger's transport-intent transition with the
    /// launch record: a fresh intent records `launch`, never overwriting a
    /// different record; an existing intent recalls its recorded launch.
    ///
    /// # Errors
    /// Refuses a fresh intent for which a different launch is already
    /// recorded, so the enclosing transaction rolls back.
    // r[impl kiln.implementation.lattice_cli.scenario.bound_root]
    pub fn start(
        &mut self,
        identity: &crate::types::ContentId,
        previously_started: bool,
        launch: Option<&TransportLaunch>,
    ) -> crate::types::CoreResult<TransportStart> {
        if previously_started {
            return Ok(TransportStart::Recover(self.recall(identity)));
        }
        if let Some(launch) = launch {
            match self.launches.get(identity.as_str()) {
                Some(recorded) if recorded != launch => {
                    return Err(super::ops::refusal(
                        "implementation_transport_launch_conflict",
                        "dispatch.launch",
                        "a different launch is already recorded for this attempt",
                    ));
                }
                Some(_) => {}
                None => {
                    self.launches
                        .insert(identity.as_str().to_string(), launch.clone());
                }
            }
        }
        Ok(TransportStart::Fresh)
    }

    /// The launch recorded for this attempt, if any.
    #[must_use]
    pub fn recall(&self, identity: &crate::types::ContentId) -> Option<TransportLaunch> {
        self.launches.get(identity.as_str()).cloned()
    }

    /// Remove the record when the attempt's transport intent is settled.
    pub fn remove(&mut self, identity: &crate::types::ContentId) {
        self.launches.remove(identity.as_str());
    }
}
