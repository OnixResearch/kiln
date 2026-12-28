## Why

`runtime/kiln-aspen-host` (the CI host) links Molten `22f8ded26ca1907c29948e08b53f35df23080733`. On 2026-11-29 a trial bump to Aspen `9065a4fa8dadeecc9f80d69de40824c7bfb4eced` (621 commits later) failed to compile with 59 errors: the native-host, content-store and fabric APIs the host uses were renamed or removed. The host's extension protocol and Aspen profile are also pinned through `kiln-adapter-aspen` at Kiln `69afc2697f4330005797256135ae81b2722a125c` (`ASPEN_REVISION = 22f8ded2`, native-host profile schemas v2), `config/aspen-runtime-profile.ncl`, `config/contracts.ncl`, the `fixtures/aspen/runtime/22f8ded2…` producer fixtures, `kiln-hosted`'s `SELECTED_MOLTEN_REVISION` and the release evidence. The stale pin is therefore a cohort port, not a revision bump.

Missing at `9065a4fa8` (from the failed build):

- `system_extension`: `NativeSystemExtensionService` (now a `Supervisor`), `NativeProcessSystemExtensionExecutor`, `LiveExecutionAdapter`, `NativeExecutionTemplate`, `NativeCallbackContext`, `ResolvedExecutionContext`, `CanonicalExecutionProfile`, `CanonicalAdmittedSystemExtensionManifest`, `canonical_admit_execution_profile`, `canonical_admit_system_extension_manifest`, `SharedNativeCallbackValuePort`, `shared_native_callback_value_port`, `DurableNativeHostJournal`, `NativeValuePortFailure`, `NativeValuePortFailureKind`, `NativeValuePublicationReceipt`, `admit_native_callback_value`, `CanonicalEffectCompletion`, `CanonicalCallbackReceipt`, `HostDispatchResult`, `PublishedExecutionStream`, `RetainedExecutionStream`, `ExecutionOutputPublicationError`;
- `content_store_adapter`: `ContentCommandInput`, `content_command`, `content_adapter_profile`, `LiveIrohIdentity`, `LiveIrohPublication`, `publish_live_iroh_chunks`, `execute_live_iroh_stream_get`, `execute_local_stream_get`, `execute_local_stream_put`, `assemble_verified_content`;
- `fabric`: `CanonicalFabricPortBinding`; also `canonical_durable_profile`, `CanonicalDurableProfile`, `canonical_crypto_profile`, `NodeStateNamespace` and `MoltenError` paths.

The resolution also needs `preserves` `5.0.0-rc.10` (the host pins `=5.0.0-rc.8`) and `serde_json` `1.0.149` (the host requires `^1.0.150`; Molten's `basalt`/`ucan` pin `=1.0.149`).

## What Changes

- Port the host's native-host, durability, content and effect shells to current Molten APIs, preserving their admission, journal, recovery and identity behavior.
- Repin the Kiln protocol/adapter cohort the host consumes (or move the needed adapters into the runtime) so the admitted Aspen profile names the Molten revision actually linked.
- Regenerate the Aspen producer fixtures and update the profile contracts, `SELECTED_MOLTEN_REVISION` and the docs that name `22f8ded2`.
- Re-run the host's native qualification drills for the new cohort; old receipts do not carry over.

## Capabilities

### Modified Capabilities

- `aspen-host-bridge`: the reviewed Aspen host cohort moves to a current Molten revision.

## Impact

`runtime/kiln-aspen-host`, `crates/kiln-adapter-aspen`, `crates/kiln-hosted`, `config/`, `fixtures/aspen/runtime/`, release evidence and docs. The migration bridge does not depend on this: it ships in `runtime/kiln-migration-bridge` with its own Molten pin (`carry-ch-migration-over-aspen-direct`).
