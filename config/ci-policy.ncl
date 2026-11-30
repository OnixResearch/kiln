let Quantity = import "../vendor/quantity-contracts/contracts/quantity.ncl" in

let SchemaVersion = 1 in
let MaxEffectsPerRepo = 64 in
let MaxEffectDeps = 16 in
let MaxBranchPatterns = 32 in
let DefaultEffectTimeoutSecs = 1800 in
let MinEffectTimeoutSecs = 10 in
let MaxEffectTimeoutSecs = 14400 in
let MaxAttrPathBytes = 256 in
let MaxLockNameBytes = 64 in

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

let PositiveSeconds = fun meaning =>
  QuantityInteger meaning "time" "second" "difference" false
in

let BoundedEffectTimeoutSeconds =
  std.contract.custom (fun label value =>
    let checked = std.contract.apply (PositiveSeconds "effect execution timeout") label value in
    let current_q = make_quantity_record "effect execution timeout" "time" "second" "difference" checked in
    let min_q = make_quantity_record "effect execution timeout" "time" "second" "difference" MinEffectTimeoutSecs in
    let max_q = make_quantity_record "effect execution timeout" "time" "second" "difference" MaxEffectTimeoutSecs in
    let _cmp_min = std.contract.apply Quantity.Comparison label { left = current_q, right = min_q } in
    let _cmp_max = std.contract.apply Quantity.Comparison label { left = current_q, right = max_q } in
    if checked < MinEffectTimeoutSecs || checked > MaxEffectTimeoutSecs then
      label
      |> std.contract.label.with_message "effect timeout_secs must fall within %{std.string.from_number MinEffectTimeoutSecs}..=%{std.string.from_number MaxEffectTimeoutSecs}"
      |> std.contract.blame
    else
      'Ok checked
  )
in

let NonEmptyString =
  std.contract.from_predicate (fun value =>
    std.is_string value && std.string.length value > 0 && std.string.trim value == value
  )
in

let Repository =
  std.contract.from_predicate (fun name =>
    std.is_string name
    && std.string.is_match "^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$" name
  )
in

let AttrPath =
  std.contract.from_predicate (fun value =>
    std.is_string value
    && std.string.length value > 0
    && std.string.length value <= MaxAttrPathBytes
    && std.string.trim value == value
  )
in

let SafeRelativeDir =
  std.contract.from_predicate (fun value =>
    std.is_string value
    && std.string.length value > 0
    && !(std.string.is_match "^/" value)
    && !(std.string.is_match "\\\\" value)
    && !(std.string.is_match "(^|/)\\.\\.(/|$)" value)
    && !(std.string.is_match "//" value)
  )
in

let SafeRelativeFile =
  std.contract.from_predicate (fun value =>
    std.is_string value
    && std.string.length value > 0
    && !(std.string.is_match "^/" value)
    && !(std.string.is_match "\\\\" value)
    && !(std.string.is_match "(^|/)(\\.|\\.\\.)(/|$)" value)
    && !(std.string.is_match "//" value)
  )
in

let NullableLockName =
  std.contract.from_predicate (fun value =>
    value == null
    || (
      std.is_string value
      && std.string.length value > 0
      && std.string.length value <= MaxLockNameBytes
      && std.string.is_match "^[!-~]+$" value
      && !(std.string.is_match "\\\\" value)
      && !(std.string.is_match "(^|/)(\\.|\\.\\.)(/|$)" value)
    )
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

let EffectTrigger =
  std.contract.custom (fun label value =>
    if !std.is_record value || !(std.record.has_field "kind" value) || !std.is_string value.kind then
      label
      |> std.contract.label.with_message "effect trigger must be a record with a string `kind` field"
      |> std.contract.blame
    else if value.kind == "on_push" || value.kind == "on_tag" || value.kind == "on_pull_request" then
      'Ok (std.contract.apply { kind | String } label value)
    else if value.kind == "scheduled" then
      if std.record.has_field "cron" value then
        'Ok (std.contract.apply { kind | String, cron | NonEmptyString } label value)
      else
        label
        |> std.contract.label.with_message "scheduled trigger requires a non-empty `cron` field"
        |> std.contract.blame
    else
      label
      |> std.contract.label.with_message "unknown effect trigger kind `%{value.kind}`"
      |> std.contract.blame
  )
in

let EffectFailureAction =
  std.contract.from_predicate (fun value =>
    value == "fail_only" || value == "self_heal" || value == "escalate"
  )
in

let EffectSpec = {
  name | NonEmptyString,
  attr_path | AttrPath,
  triggers | Array EffectTrigger,
  depends_on | BoundedArray MaxEffectDeps NonEmptyString | default = [],
  lock_name | NullableLockName | default = null,
  timeout_secs | BoundedEffectTimeoutSeconds | default = DefaultEffectTimeoutSecs,
  skip_if_unchanged | Bool | default = true,
  on_failure | EffectFailureAction | default = "fail_only",
}
in

let ValidEffectsDag =
  std.contract.custom (fun label value =>
    let checked = std.contract.apply (BoundedArray MaxEffectsPerRepo EffectSpec) label value in
    let names = std.array.map (fun eff => eff.name) checked in
    let unique_names =
      std.array.all
        (fun name => std.array.length (std.array.filter (fun other => name == other) names) == 1)
        names
    in
    let valid_deps =
      std.array.all
        (fun eff =>
          std.array.all
            (fun dep =>
              dep != eff.name
              && std.array.elem dep names
              && std.array.length (std.array.filter (fun other => dep == other) eff.depends_on) == 1
            )
            eff.depends_on
        )
        checked
    in
    if !unique_names then
      label
      |> std.contract.label.with_message "effect names must be unique within a repository policy"
      |> std.contract.blame
    else if !valid_deps then
      label
      |> std.contract.label.with_message "effect depends_on must reference unique existing non-self effects"
      |> std.contract.blame
    else
      'Ok checked
  )
in

let CiRepoPolicy = {
  schema_version | std.contract.from_predicate (fun v => v == SchemaVersion),
  repository | Repository,
  default_branch | NonEmptyString,
  attribute | AttrPath,
  flake_dir | SafeRelativeDir | default = ".",
  lock_file | SafeRelativeFile | default = "flake.lock",
  build_branches | BoundedArray MaxBranchPatterns NonEmptyString | default = ["main"],
  effects_branches | BoundedArray MaxBranchPatterns NonEmptyString | default = ["main"],
  effects_on_pull_requests | Bool | default = false,
  trusted_associations | Array NonEmptyString | default = ["OWNER", "MEMBER"],
  id_token_audiences | Array NonEmptyString | default = [],
  effects | ValidEffectsDag | default = [],
}
in

{
  schema_version = SchemaVersion,
  repository = "OnixResearch/kiln",
  default_branch = "main",
  attribute = "checks.x86_64-linux.default",
  flake_dir = ".",
  lock_file = "flake.lock",
  build_branches = ["main", "release/*"],
  effects_branches = ["main"],
  effects_on_pull_requests = false,
  trusted_associations = ["OWNER", "MEMBER", "COLLABORATOR"],
  id_token_audiences = ["kiln://effects/OnixResearch/kiln"],
  effects = [
    {
      name = "cache-warm",
      attr_path = "packages.x86_64-linux.default",
      triggers = [
        { kind = "on_push" },
      ],
      depends_on = [],
      lock_name = null,
      timeout_secs = DefaultEffectTimeoutSecs,
      skip_if_unchanged = true,
      on_failure = "fail_only",
    },
    {
      name = "publish-closure",
      attr_path = "packages.x86_64-linux.kiln-cli",
      triggers = [
        { kind = "on_push" },
        { kind = "on_tag" },
      ],
      depends_on = ["cache-warm"],
      lock_name = "publish-closure",
      timeout_secs = DefaultEffectTimeoutSecs,
      skip_if_unchanged = true,
      on_failure = "escalate",
    },
  ],
} | CiRepoPolicy
