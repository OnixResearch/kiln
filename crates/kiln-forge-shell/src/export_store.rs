//! Shared canonical observation encoder and atomic alias-checked file exporter
//! used by forge adapters (`kiln-adapter-gitea`, `kiln-adapter-github`, and
//! peers).

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use kiln_ci_core::domain::{Event, Outcome, State};
use kiln_ci_core::forge_adapter::{
    ForgeObservation, MAXIMUM_EVENT_IDENTITY_BYTES, MAXIMUM_OBSERVATION_EXPORT_BYTES, RunPhase,
};
use kiln_ci_core::operations::{JournalRecord, replay};
use kiln_ci_core::workflow::WorkflowSourceContext;
use kiln_codec::encode_and_identify;
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::{CONTRACT_VERSION_V1, ContentId, ExternalRef, RunId};

use crate::replay_store::{ReplayRunRecord, ReplayStoreSchema, load_read_only};
use crate::{domain_err, infra_err};

/// Static schema and identity labels for one forge's observation export.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExportSchema {
    pub prefix: &'static str,
    pub display_name: &'static str,
    pub observation_schema: &'static str,
    pub stream_kind: &'static str,
    pub msg_io_bound: &'static str,
}

/// Construct a compile-time [`ExportSchema`] for a forge prefix and display name.
#[macro_export]
macro_rules! export_schema {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        observation_schema: $schema:expr $(,)?
    ) => {
        $crate::export_store::ExportSchema {
            prefix: $prefix,
            display_name: $display,
            observation_schema: $schema,
            stream_kind: concat!($prefix, "-run"),
            msg_io_bound: concat!($display, " observation exceeds its byte bound"),
        }
    };
}

/// Define a forge-specific `export` module surface (`OBSERVATION_SCHEMA`,
/// `MAXIMUM_EVENT_IDENTITY_BYTES`, `MAXIMUM_EXPORT_BYTES`,
/// `encode_observation`, `export_observation`) backed by [`crate::export_store`].
#[macro_export]
macro_rules! define_forge_export {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        observation_schema: $schema:literal,
        admitted_config: $admitted:ty,
        replay_schema: $replay_schema:expr,
        run_record: $run_record:ty $(,)?
    ) => {
        pub use kiln_ci_core::forge_adapter::{
            MAXIMUM_EVENT_IDENTITY_BYTES, MAXIMUM_OBSERVATION_EXPORT_BYTES as MAXIMUM_EXPORT_BYTES,
        };

        pub const OBSERVATION_SCHEMA: &str = $schema;

        const EXPORT_SCHEMA: $crate::export_store::ExportSchema = $crate::export_schema!(
            prefix: $prefix,
            display_name: $display,
            observation_schema: OBSERVATION_SCHEMA,
        );

        pub fn encode_observation(
            admitted: &$admitted,
            run: &kiln_types::ContentId,
            database_snapshot: Option<&std::path::Path>,
        ) -> kiln_provider_api::PortResult<Vec<u8>> {
            $crate::export_store::encode_observation::<$run_record>(
                &$replay_schema,
                &EXPORT_SCHEMA,
                &$crate::export_store::ExportRequest {
                    replay_database_path: &admitted.config.replay_database_path,
                    profile_identity: &admitted.identity,
                    maximum_record_bytes: admitted.config.maximum_record_bytes,
                    run,
                    database_snapshot,
                },
            )
        }

        pub fn export_observation(
            admitted: &$admitted,
            profile_path: &std::path::Path,
            run: &kiln_types::ContentId,
            output: &std::path::Path,
            database_snapshot: Option<&std::path::Path>,
        ) -> kiln_provider_api::PortResult<()> {
            $crate::export_store::export_observation::<$run_record>(
                &$replay_schema,
                &EXPORT_SCHEMA,
                &$crate::export_store::ExportRequest {
                    replay_database_path: &admitted.config.replay_database_path,
                    profile_identity: &admitted.identity,
                    maximum_record_bytes: admitted.config.maximum_record_bytes,
                    run,
                    database_snapshot,
                },
                profile_path,
                output,
            )
        }
    };
}

/// Owned fields extracted from a validated forge run record for observation export.
#[derive(Debug)]
pub struct ExportableRun {
    pub run_identity: ContentId,
    pub profile_identity: ContentId,
    pub run_id: RunId,
    pub phase: RunPhase,
    pub outcome: Outcome,
    pub declared_source: Option<WorkflowSourceContext>,
    pub ci_state: State,
    pub events: Vec<Event>,
}

/// Conversion from a durable forge run record into an [`ExportableRun`].
pub trait ExportableRunRecord: ReplayRunRecord {
    fn into_exportable(self) -> PortResult<ExportableRun>;
}

/// Parameters identifying one durable forge run to encode or export.
#[derive(Clone, Copy, Debug)]
pub struct ExportRequest<'a> {
    pub replay_database_path: &'a Path,
    pub profile_identity: &'a ContentId,
    pub maximum_record_bytes: usize,
    pub run: &'a ContentId,
    pub database_snapshot: Option<&'a Path>,
}

/// Read-only load one run from the forge replay store, verify canonical journal
/// replay against durable CI state, and encode the bounded observation JSON.
pub fn encode_observation<R: ExportableRunRecord>(
    replay_schema: &ReplayStoreSchema,
    export_schema: &ExportSchema,
    request: &ExportRequest<'_>,
) -> PortResult<Vec<u8>> {
    let p = export_schema.prefix;
    let d = export_schema.display_name;
    let record: R = load_read_only(
        replay_schema,
        request
            .database_snapshot
            .unwrap_or(request.replay_database_path),
        request.profile_identity,
        request.run,
        request
            .maximum_record_bytes
            .min(MAXIMUM_OBSERVATION_EXPORT_BYTES),
    )?;
    let exportable = record.into_exportable()?;
    let stream = ExternalRef::new("kiln", export_schema.stream_kind, request.run.as_str())?;
    let mut records = Vec::with_capacity(exportable.events.len());
    for (revision, event) in exportable.events.into_iter().enumerate() {
        let (_, identity) =
            encode_and_identify(&event, MAXIMUM_EVENT_IDENTITY_BYTES).map_err(|_| {
                domain_err(
                    &format!("{p}_export_event_bound"),
                    &format!("{p}.export"),
                    &format!("{d} event exceeds its canonical identity encoding bound"),
                )
            })?;
        records.push(JournalRecord {
            schema_version: CONTRACT_VERSION_V1,
            stream: stream.clone(),
            expected_revision: u64::try_from(revision).map_err(|_| export_bound(export_schema))?,
            event_identity: ExternalRef::new("kiln", "ci-event-blake3", identity.as_str())?,
            event,
        });
    }
    let replayed = replay(&State::default(), &records)?;
    if replayed != exportable.ci_state
        || replayed.runs.get(&exportable.run_id).map(|r| r.outcome) != Some(exportable.outcome)
    {
        return Err(domain_err(
            &format!("{p}_export_replay"),
            &format!("{p}.export"),
            &format!("{d} canonical journal replay differs from its validated durable state"),
        ));
    }
    let document = ForgeObservation {
        schema: export_schema.observation_schema,
        identity: &exportable.run_identity,
        run_identity: &exportable.run_identity,
        profile_identity: &exportable.profile_identity,
        run_id: &exportable.run_id,
        phase: exportable.phase,
        outcome: exportable.outcome,
        declared_source: &exportable.declared_source,
        records,
    };
    let mut writer = BoundedOutput {
        buffer: Vec::new(),
        bound_message: export_schema.msg_io_bound,
    };
    serde_json::to_writer(&mut writer, &document).map_err(|_| export_bound(export_schema))?;
    writer
        .write_all(b"\n")
        .map_err(|_| export_bound(export_schema))?;
    Ok(writer.buffer)
}

/// Atomically export one validated forge observation JSON document to `output`,
/// refusing any alias to the profile, replay database, snapshot, or SQLite sidecars.
pub fn export_observation<R: ExportableRunRecord>(
    replay_schema: &ReplayStoreSchema,
    export_schema: &ExportSchema,
    request: &ExportRequest<'_>,
    profile_path: &Path,
    output: &Path,
) -> PortResult<()> {
    let output = checked_output(
        export_schema,
        request.replay_database_path,
        profile_path,
        output,
        request.database_snapshot,
    )?;
    let bytes = encode_observation::<R>(replay_schema, export_schema, request)?;
    let parent = output
        .parent()
        .ok_or_else(|| output_path_error(export_schema))?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| output_error(export_schema))?;
    temporary
        .write_all(&bytes)
        .map_err(|_| output_error(export_schema))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|_| output_error(export_schema))?;
    // Recheck aliases after encoding; never truncate a source, even on failure.
    checked_output(
        export_schema,
        request.replay_database_path,
        profile_path,
        &output,
        request.database_snapshot,
    )?;
    temporary
        .persist(&output)
        .map_err(|_| output_error(export_schema))?;
    Ok(())
}

fn checked_output(
    schema: &ExportSchema,
    replay_database_path: &Path,
    profile_path: &Path,
    output: &Path,
    database_snapshot: Option<&Path>,
) -> PortResult<PathBuf> {
    let name = output
        .file_name()
        .ok_or_else(|| output_path_error(schema))?;
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let output = std::fs::canonicalize(parent)
        .map_err(|_| output_path_error(schema))?
        .join(name);
    match std::fs::symlink_metadata(&output) {
        Ok(metadata) if !metadata.file_type().is_file() => return Err(output_path_error(schema)),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(output_path_error(schema)),
    }
    let mut protected = vec![
        replay_database_path.to_path_buf(),
        profile_path.to_path_buf(),
    ];
    if let Some(snapshot) = database_snapshot {
        protected.push(snapshot.to_path_buf());
    }
    let databases = [Some(replay_database_path), database_snapshot];
    for database in databases.into_iter().flatten() {
        let paths = [
            Some(database.to_path_buf()),
            std::fs::canonicalize(database).ok(),
        ];
        for path in paths.into_iter().flatten() {
            for suffix in ["-wal", "-shm", "-journal"] {
                let mut sidecar = path.as_os_str().to_os_string();
                sidecar.push(suffix);
                protected.push(PathBuf::from(sidecar));
            }
        }
    }
    for source in protected {
        let resolved = match std::fs::canonicalize(&source) {
            Ok(path) => path,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                if let Some(name) = source.file_name() {
                    let parent = source
                        .parent()
                        .filter(|parent| !parent.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."));
                    std::fs::canonicalize(parent)
                        .map(|parent| parent.join(name))
                        .unwrap_or(source)
                } else {
                    source
                }
            }
            Err(_) => return Err(output_path_error(schema)),
        };
        if resolved == output || same_file(schema, &resolved, &output)? {
            return Err(output_path_error(schema));
        }
    }
    Ok(output)
}

fn same_file(schema: &ExportSchema, left: &Path, right: &Path) -> PortResult<bool> {
    let handle = |path: &Path| match same_file::Handle::from_path(path) {
        Ok(handle) => Ok(Some(handle)),
        // A snapshot may be exported where the original service namespace is inaccessible.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) =>
        {
            Ok(None)
        }
        Err(_) => Err(output_path_error(schema)),
    };
    Ok(match (handle(left)?, handle(right)?) {
        (Some(left), Some(right)) => left == right,
        (Some(_), None) | (None, Some(_)) | (None, None) => false,
    })
}

struct BoundedOutput {
    buffer: Vec<u8>,
    bound_message: &'static str,
}

impl Write for BoundedOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAXIMUM_OBSERVATION_EXPORT_BYTES.saturating_sub(self.buffer.len()) {
            return Err(io::Error::other(self.bound_message));
        }
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn export_bound(schema: &ExportSchema) -> PortFailure {
    domain_err(
        &format!("{}_export_bound", schema.prefix),
        &format!("{}.export", schema.prefix),
        &format!(
            "{} observation exceeds its bounded JSON encoding",
            schema.display_name
        ),
    )
}

fn output_path_error(schema: &ExportSchema) -> PortFailure {
    domain_err(
        &format!("{}_export_output", schema.prefix),
        &format!("{}.export.output", schema.prefix),
        &format!(
            "{} export requires a regular output distinct from its profile, database and database sidecars",
            schema.display_name
        ),
    )
}

fn output_error(schema: &ExportSchema) -> PortFailure {
    infra_err(
        &format!("{}_export_write", schema.prefix),
        &format!(
            "{} observation could not be atomically installed",
            schema.display_name
        ),
    )
}
