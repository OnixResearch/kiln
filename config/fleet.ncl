let Quantity = import "../vendor/quantity-contracts/contracts/quantity.ncl" in
let make_quantity_record = fun meaning dimension unit character raw =>
  {
    specification = {
      meaning = meaning,
      dimension = dimension,
      unit = unit,
      character = character,
    },
    value = raw,
    non_negative = true,
  }
in
let QuantityInteger = fun meaning dimension unit character allow_zero =>
  std.contract.custom (fun label value =>
    if !std.is_number value || !std.number.is_integer value then
      label
      |> std.contract.label.with_message "%{meaning}: expected an integer %{unit}"
      |> std.contract.blame
    else if (!allow_zero && value <= 0) || (allow_zero && value < 0) then
      label
      |> std.contract.label.with_message "%{meaning}: expected a %{if allow_zero then "non-negative" else "positive"} integer %{unit}"
      |> std.contract.blame
    else
      let quantity_record = make_quantity_record meaning dimension unit character value in
      let checked = std.contract.apply Quantity.QuantityValue label quantity_record in
      'Ok checked.value
  )
in
let BoundedQuantityInteger = fun meaning dimension unit character min_val max_val =>
  std.contract.custom (fun label value =>
    let checked = std.contract.apply (QuantityInteger meaning dimension unit character (min_val == 0)) label value in
    let current_q = make_quantity_record meaning dimension unit character checked in
    let min_q = make_quantity_record meaning dimension unit character min_val in
    let max_q = make_quantity_record meaning dimension unit character max_val in
    let _cmp_min = std.contract.apply Quantity.Comparison label { left = current_q, right = min_q } in
    let _cmp_max = std.contract.apply Quantity.Comparison label { left = current_q, right = max_q } in
    if checked < min_val || checked > max_val then
      label
      |> std.contract.label.with_message "%{meaning}: expected %{unit} within %{std.string.from_number min_val}..=%{std.string.from_number max_val}"
      |> std.contract.blame
    else
      'Ok checked
  )
in
let MinMilliseconds = fun meaning min_ms =>
  std.contract.custom (fun label value =>
    let checked = std.contract.apply (QuantityInteger meaning "time" "millisecond" "difference" false) label value in
    let current_q = make_quantity_record meaning "time" "millisecond" "difference" checked in
    let min_q = make_quantity_record meaning "time" "millisecond" "difference" min_ms in
    let _cmp_min = std.contract.apply Quantity.Comparison label { left = current_q, right = min_q } in
    if checked < min_ms then
      label
      |> std.contract.label.with_message "%{meaning}: expected at least %{std.string.from_number min_ms} millisecond"
      |> std.contract.blame
    else
      'Ok checked
  )
in
let PositiveMilliseconds = fun meaning =>
  QuantityInteger meaning "time" "millisecond" "difference" false
in
let NonNegativeMilliseconds = fun meaning =>
  QuantityInteger meaning "time" "millisecond" "difference" true
in
let BoundedMilliseconds = fun meaning min_ms max_ms =>
  BoundedQuantityInteger meaning "time" "millisecond" "difference" min_ms max_ms
in
let BoundedBytes = fun meaning min_bytes max_bytes =>
  BoundedQuantityInteger meaning "information" "byte" "absolute" min_bytes max_bytes
in
let BoundedInteger = fun meaning min_val max_val =>
  std.contract.custom (fun label value =>
    if !std.is_number value || !std.number.is_integer value || value < min_val || value > max_val then
      label
      |> std.contract.label.with_message "%{meaning}: expected an integer within %{std.string.from_number min_val}..=%{std.string.from_number max_val}"
      |> std.contract.blame
    else
      'Ok value
  )
in
let BoundedArray = fun max_len ElemContract =>
  std.contract.custom (fun label value =>
    if !std.is_array value then
      label
      |> std.contract.label.with_message "expected an array"
      |> std.contract.blame
    else if std.array.length value > max_len then
      label
      |> std.contract.label.with_message "array length exceeds bound %{std.string.from_number max_len}"
      |> std.contract.blame
    else
      'Ok (std.contract.apply (Array ElemContract) label value)
  )
in
let HttpUrl =
  std.contract.from_predicate (fun value =>
    std.is_string value
    && std.string.length value > 0
    && std.string.length value <= 2048
    && std.string.is_match "^https?://[^\\s/@]+(:[0-9]+)?(/[^\\s?#]*)?$" value
  )
in
let Nullable = fun Contract =>
  std.contract.custom (fun label value =>
    if value == null then 'Ok value else 'Ok (std.contract.apply Contract label value)
  )
in
let NonEmptyString =
  std.contract.from_predicate (fun value =>
    std.is_string value && std.string.length value > 0
  )
in
let is_absolute_path = fun value =>
  std.is_string value
  && std.string.is_match "^/" value
  && !(std.string.is_match "(^|/)\\.\\.(/|$)" value)
in
let AbsolutePath = std.contract.from_predicate is_absolute_path in
let NullableAbsolutePath =
  std.contract.from_predicate (fun value =>
    value == null || is_absolute_path value
  )
in
let NullableNonEmptyString =
  std.contract.from_predicate (fun value =>
    value == null || (std.is_string value && std.string.length value > 0)
  )
in
let is_machine_label = fun value =>
  std.is_string value
  && std.string.length value <= 63
  && std.string.is_match "^[a-z0-9][a-z0-9-]*$" value
in
let MachineLabel = std.contract.from_predicate is_machine_label in
let GroupName =
  std.contract.from_predicate (fun value =>
    std.is_string value
    && std.string.length value <= 64
    && std.string.is_match "^[A-Za-z0-9_-][A-Za-z0-9._-]*[A-Za-z0-9_-]$" value
  )
in
let Count =
  std.contract.from_predicate (fun value =>
    std.is_number value && std.number.is_integer value && value >= 0
  )
in
let Positive =
  std.contract.from_predicate (fun value =>
    std.is_number value && std.number.is_integer value && value > 0
  )
in
let is_ipv4_listen = fun value =>
  std.string.is_match "^(127\\.[0-9]+\\.[0-9]+\\.[0-9]+|100\\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\\.[0-9]+\\.[0-9]+):[0-9]+$" value
in
let is_ipv6_listen = fun value =>
  std.string.is_match "^\\[(::1|fd7a:115c:a1e0:[0-9a-f:]*)\\]:[0-9]+$" value
in
# Loopback and tailnet (100.64.0.0/10, fd7a:115c:a1e0::/48) listen addresses only.
let ListenAddress =
  std.contract.from_predicate (fun value =>
    std.is_string value && (is_ipv4_listen value || is_ipv6_listen value)
  )
in
let NodeName =
  std.contract.from_predicate (fun value =>
    std.is_string value
    && std.string.length value <= 253
    && std.string.is_match "^[A-Za-z0-9._-]+$" value
  )
in
let Peers =
  std.contract.from_predicate (fun value =>
    std.is_record value
    && std.array.all
      (fun node => std.string.is_match "^[A-Za-z0-9._-]+$" node)
      (std.record.fields value)
    && std.array.all is_machine_label (std.record.values value)
  )
in
let Repository =
  std.contract.from_predicate (fun name =>
    std.is_string name
    && std.string.is_match "^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$" name
  )
in
let CaptureRepositories =
  std.contract.from_predicate (fun value =>
    std.is_record value
    && std.array.all
      (fun name => std.string.is_match "^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$" name)
      (std.record.fields value)
  )
in
let placeholders = [
  "{attempt}",
  "{fence}",
  "{database}",
  "{enrollment}",
  "{verification_profile}",
  "{authority}",
  "{handoff}",
  "{repository}",
]
in
# An absolute program followed by arguments; braces only as whole known
# placeholders, which the service substitutes.
let NullableArgv =
  std.contract.from_predicate (fun value =>
    value == null
    || (
      std.is_array value
      && std.array.length value > 0
      && std.array.length value <= 64
      && is_absolute_path (std.array.at 0 value)
      && std.array.all
        (fun argument =>
          std.is_string argument
          && (
            !(std.string.is_match "[{}]" argument)
            || std.array.elem argument placeholders
          )
        )
        value
    )
  )
in
# herdr agent kinds Kiln admits.
let AgentKind = [| 'omp, 'claude, 'codex, 'agy |] in
# The kiln-adapter-swarm `SwarmConfig`, field for field.
let Swarm = {
  enabled | Bool | default = true,
  executable | String | AbsolutePath,
  state_dir | String | AbsolutePath,
  config_file | NullableAbsolutePath | default = null,
  server | NullableNonEmptyString | default = null,
  group | String | GroupName | default = "bots.claims",
  from | String | NonEmptyString,
  timeout_ms | Number | BoundedMilliseconds "swarm command timeout" 100 300000 | default = 30000,
  read_limit | Number | Positive | default = 50,
  max_output_bytes | Number | BoundedBytes "swarm command output budget" 1024 4194304 | default = 1048576,
  no_relays | Bool | default = true,
  environment | { _ : String } | default = {},
}
in
let from_address = fun from =>
  let found = std.string.find "<([^>]*)>" from in
  if found.index < 0 then std.string.trim from else std.array.at 0 found.groups
in
# Kiln posts with its own From: never `<machine>@swarm.local` of a listed machine.
let OwnFrom = fun machines =>
  std.contract.from_predicate (fun swarm =>
    swarm == null
    || (
      let address = std.string.lowercase (from_address swarm.from) in
      std.array.all (fun machine => address != "%{machine}@swarm.local") machines
    )
  )
in
let Capture = {
  git | String | AbsolutePath,
  tar | String | AbsolutePath,
  export_root | String | AbsolutePath,
  # Files named `<verification profile content id>.json`.
  verification_profiles | String | AbsolutePath,
  repositories | CaptureRepositories | { _ : { authority | String | AbsolutePath } },
  verify_argv | NullableArgv | default = null,
  publish_argv | NullableArgv | default = null,
  preserve_git_ai_notes | Bool | default = false,
}
in
let TaintEffect = [| 'NoSchedule, 'PreferNoSchedule, 'NoExecute |] in
let MachineTaint = {
  key | String | NonEmptyString,
  value | String | default = "",
  effect | TaintEffect,
}
in
let FleetDisruptionBudget = {
  name | String | NonEmptyString,
  hosts
    | Array MachineLabel
    | std.contract.from_predicate (fun hosts => std.array.length hosts > 0),
  max_unavailable | Number | Count,
}
in
let ValidDisruptionBudgets = fun machines =>
  std.contract.custom (fun label budgets =>
    let checked = std.contract.apply (BoundedArray 32 FleetDisruptionBudget) label budgets in
    let names = std.array.map (fun b => b.name) checked in
    let unique_names =
      std.array.all
        (fun name => std.array.length (std.array.filter (fun other => name == other) names) == 1)
        names
    in
    let known_hosts =
      std.array.all
        (fun b => std.array.all (fun host => std.array.elem host machines) b.hosts)
        checked
    in
    if !unique_names then
      label
      |> std.contract.label.with_message "disruption_budgets names must be unique"
      |> std.contract.blame
    else if !known_hosts then
      label
      |> std.contract.label.with_message "disruption_budgets hosts must be enrolled machines"
      |> std.contract.blame
    else
      'Ok checked
  )
in
let ValidTaints = fun machines =>
  std.contract.custom (fun label taints =>
    let checked = std.contract.apply { _ : BoundedArray 32 MachineTaint } label taints in
    let host_keys = std.record.fields checked in
    if !(std.array.all (fun host => std.array.elem host machines) host_keys) then
      label
      |> std.contract.label.with_message "taints keys must be enrolled machines"
      |> std.contract.blame
    else
      'Ok checked
  )
in
let Policy = {
  tick_ms | Number | MinMilliseconds "dispatch tick cadence" 1000 | default = 15000,
  attempt_lease_ms | Number | BoundedMilliseconds "attempt lease duration" 1 86400000 | default = 3600000,
  renew_before_ms | Number | PositiveMilliseconds "lease renewal lead window" | default = 600000,
  blocked_decision_after_ms | Number | PositiveMilliseconds "blocked decision timeout" | default = 300000,
  nudge_after_ms | Number | PositiveMilliseconds "stalled attempt nudge delay" | default = 600000,
  max_nudges | Number | BoundedInteger "maximum nudges" 0 10 | default = 2,
  claim_lease_ms | Number | BoundedMilliseconds "claim lease duration" 60000 14400000 | default = 3600000,
  max_claim_lease_ms | Number | BoundedMilliseconds "claim lease duration" 60000 14400000 | default = 14400000,
  stale_observation_after_ms | Number | NonNegativeMilliseconds "observation staleness threshold" | default = 900000,
  stale_keep_waiting_leases | Number | BoundedInteger "stale keep-waiting leases" 1 16 | default = 2,
}
in
let PolicyConsistency =
  std.contract.custom (fun label policy =>
    let claim_q = make_quantity_record "claim lease duration" "time" "millisecond" "difference" policy.claim_lease_ms in
    let max_claim_q = make_quantity_record "claim lease duration" "time" "millisecond" "difference" policy.max_claim_lease_ms in
    let _cmp_claim = std.contract.apply Quantity.Comparison label { left = claim_q, right = max_claim_q } in
    let renew_q = make_quantity_record "attempt lease timing" "time" "millisecond" "difference" policy.renew_before_ms in
    let attempt_q = make_quantity_record "attempt lease timing" "time" "millisecond" "difference" policy.attempt_lease_ms in
    let _cmp_attempt = std.contract.apply Quantity.Comparison label { left = renew_q, right = attempt_q } in
    if policy.claim_lease_ms > policy.max_claim_lease_ms then
      label
      |> std.contract.label.with_message "policy.claim_lease_ms must not exceed policy.max_claim_lease_ms"
      |> std.contract.blame
    else if policy.renew_before_ms >= policy.attempt_lease_ms then
      label
      |> std.contract.label.with_message "policy.renew_before_ms must be strictly less than policy.attempt_lease_ms"
      |> std.contract.blame
    else
      'Ok policy
  )
in
# `kiln-fleet` service configuration, schema kiln.fleet.v1. The service
# repeats every check at load and also refuses unknown fields.
{
  schema = "kiln.fleet.v1",
  # Coordinator machine label.
  machine | String | MachineLabel,
  listen | Array ListenAddress,
  # Tailscale node name (as `tailscale whois` reports it) to machine label.
  peers | Peers | default = {},
  # Machines that may cancel attempts and answer decisions.
  operators
    | Array MachineLabel
    | std.contract.from_predicate (fun operators =>
      std.array.all
        (fun operator => operator == machine || std.array.elem operator (std.record.values peers))
        operators
    )
    | default
    = [],
  # Explicit local-operator profile for protected implementation effects.
  authority_operator | String | MachineLabel | optional,
  # Exported kiln.implementation-authority-config.v1; exclusive with authority_operator.
  authority_config | String | AbsolutePath | optional,
  tailscale | String | AbsolutePath,
  implementer | { database | String | AbsolutePath, enrollment | String | AbsolutePath },
  # kiln.fleet-inventory.v1 JSON (config/fleet-inventory.ncl).
  inventory | String | AbsolutePath,
  # Optional read-only Core endpoint; empty alias maps the local Core.
  herdr_core
    | { socket | String | AbsolutePath, version | String, hosts | { _ | String } }
    | std.contract.from_predicate (fun core =>
      core.version == "0.1.19"
      && (let labels = std.record.fields core.hosts in
          let aliases = std.record.values core.hosts in
          std.array.length labels > 0
          && std.array.all (fun host => host == machine || std.array.elem host (std.record.values peers)) labels
          && std.array.all (fun alias => alias == "" || is_machine_label alias) aliases
          && std.array.all (fun alias => std.array.length (std.array.filter (fun other => alias == other) aliases) == 1) aliases)
    )
    | optional,
  swarm
    | OwnFrom ([machine] @ std.record.values peers @ operators)
    | Nullable Swarm
    | default
    = null,
  decision_group | String | GroupName | default = "bots.general",
  capture | Nullable Capture | default = null,
  policy | Policy | PolicyConsistency | default = {},
  # Optional base URL of the unified kiln-web-service Factory Control Plane.
  console_url | String | HttpUrl | optional,
  # Optional shallow local repository discovery roots (at most 32).
  repository_scan_roots | BoundedArray 32 AbsolutePath | optional,
  # Optional static Fleet Disruption Budgets seeded at coordinator startup.
  disruption_budgets
    | ValidDisruptionBudgets ([machine] @ std.record.values peers)
    | optional,
  # Optional static per-machine scheduling taints seeded at coordinator startup.
  taints
    | ValidTaints ([machine] @ std.record.values peers)
    | optional,
  # Optional absolute path for persisted Ed25519 workload identity keys.
  workload_identity_key_path | String | AbsolutePath | optional,
  # Optional OIDC/UCAN issuer URL override.
  workload_identity_issuer | String | HttpUrl | optional,
  # Optional allowed OIDC/UCAN audience allowlist override (at most 16).
  workload_identity_audiences | BoundedArray 16 NonEmptyString | optional,
  dispatch
    | {
      enabled | Bool,
      kinds | Array AgentKind,
    }
    | std.contract.from_predicate (fun dispatch =>
      !dispatch.enabled
      || (std.array.length dispatch.kinds > 0 && capture != null)
    ),
}
