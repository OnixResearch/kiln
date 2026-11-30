# r[impl quantity.contracts.specification]
# r[impl quantity.contracts.character]
# r[impl quantity.contracts.meaning]
# r[impl quantity.contracts.conversion]
# r[impl quantity.contracts.boundary]
let NonEmptyString =
  std.contract.custom (fun label value =>
    if std.is_string value && std.string.length value > 0 then
      'Ok value
    else
      label
      |> std.contract.label.with_message "expected a non-empty string"
      |> std.contract.blame
  )
in
let Character =
  std.contract.custom (fun label value =>
    if value == null
    || value == "point"
    || value == "absolute"
    || value == "difference" then
      'Ok value
    else
      label
      |> std.contract.label.with_message "quantity character must be null, point, absolute, or difference"
      |> std.contract.blame
  )
in
let FalseOnly =
  std.contract.custom (fun label value =>
    if value == false then
      'Ok value
    else
      label
      |> std.contract.label.with_message "the authoring-only boundary forbids this claim"
      |> std.contract.blame
  )
in
let QuantitySpecificationShape = {
  meaning | NonEmptyString,
  dimension | NonEmptyString,
  unit | NonEmptyString,
  character | Character,
}
in
let QuantityValueShape = {
  specification | QuantitySpecificationShape,
  value | Number,
  non_negative | Bool,
}
in
let _has_fields = fun fields value =>
  std.is_record value
  && fields
  |> std.array.all (fun field => std.record.has_field field value)
in
let _custom_contract = fun name validator =>
  std.contract.custom (fun label value =>
    validator value
    |> match {
      'Ok checked => 'Ok checked,
      'Error error =>
        label
        |> std.contract.label.with_message "%{name}: %{error.message}"
        |> std.contract.blame,
    }
  )
in
let _validate_specification = fun value =>
  if !_has_fields ["meaning", "dimension", "unit", "character"] value then
    'Error { message = "missing named meaning, dimension, unit, or character" }
  else
    'Ok (value | QuantitySpecificationShape)
in
let QuantitySpecification =
  _custom_contract "QuantitySpecification" _validate_specification
in
let _validate_quantity = fun value =>
  if !std.is_record value then
    'Error { message = "bare numbers are invalid; add a quantity specification" }
  else if !_has_fields ["specification", "value", "non_negative"] value then
    'Error { message = "missing specification, value, or explicit non_negative mark" }
  else
    'Ok (value | QuantityValueShape)
in
let QuantityValue = _custom_contract "QuantityValue" _validate_quantity in
let NegationShape = {
  operand | QuantityValue,
  result | QuantityValue,
}
in
let _validate_negation = fun value =>
  let checked = value | NegationShape in
  if checked.operand.specification.character == "absolute"
  && checked.operand.non_negative then
    'Error { message = "a non-negative absolute cannot be negated" }
  else if checked.result.specification != checked.operand.specification then
    'Error { message = "negation must preserve the quantity specification" }
  else if checked.result.value != -checked.operand.value then
    'Error { message = "negation result does not match the operand" }
  else
    'Ok checked
in
let Negation = _custom_contract "Negation" _validate_negation in
let AdditionShape = {
  left | QuantityValue,
  right | QuantityValue,
  result | QuantityValue,
  declared_operation
    | std.contract.from_predicate (fun value =>
      value == null || (std.is_string value && std.string.length value > 0)
    ),
}
in
let _validate_addition = fun value =>
  let checked = value | AdditionShape in
  if checked.left.specification.character == "point"
  && checked.right.specification.character == "point"
  && checked.declared_operation == null then
    'Error { message = "point addition requires an explicit declared operation" }
  else if checked.left.specification.meaning != checked.right.specification.meaning then
    'Error { message = "addition requires equal named meaning" }
  else if checked.left.specification.unit != checked.right.specification.unit then
    'Error { message = "addition requires equal units or an earlier declared conversion" }
  else
    'Ok checked
in
let Addition = _custom_contract "Addition" _validate_addition in
let SubstitutionShape = {
  source | QuantityValue,
  target_specification | QuantitySpecification,
  interpretation
    | std.contract.from_predicate (fun value =>
      value == null || (std.is_string value && std.string.length value > 0)
    ),
}
in
let _validate_substitution = fun value =>
  let checked = value | SubstitutionShape in
  if checked.source.specification.meaning != checked.target_specification.meaning
  && checked.interpretation == null then
    'Error { message = "different named meanings require an explicit interpretation" }
  else if checked.source.specification.dimension != checked.target_specification.dimension then
    'Error { message = "interpretation cannot change physical dimension" }
  else
    'Ok checked
in
let Substitution = _custom_contract "Substitution" _validate_substitution in
let ConversionShape = {
  source | QuantityValue,
  target | QuantityValue,
  declared | Bool,
  target_unit | NonEmptyString,
}
in
let _validate_conversion = fun value =>
  let checked = value | ConversionShape in
  if !checked.declared then
    'Error { message = "unit conversion must be explicitly declared" }
  else if checked.target.specification.unit != checked.target_unit then
    'Error { message = "the target value must carry the declared target unit" }
  else if checked.source.specification.meaning != checked.target.specification.meaning then
    'Error { message = "unit conversion cannot change named meaning" }
  else if checked.source.specification.dimension != checked.target.specification.dimension then
    'Error { message = "unit conversion cannot change physical dimension" }
  else if checked.source.specification.character != checked.target.specification.character then
    'Error { message = "unit conversion cannot change quantity character" }
  else
    'Ok checked
in
let Conversion = _custom_contract "Conversion" _validate_conversion in
let ComparisonShape = {
  left | QuantityValue,
  right | QuantityValue,
}
in
let _validate_comparison = fun value =>
  let checked = value | ComparisonShape in
  if checked.left.specification.unit != checked.right.specification.unit then
    'Error { message = "unit mismatch; declare a conversion before comparison" }
  else if checked.left.specification.meaning != checked.right.specification.meaning then
    'Error { message = "comparison requires equal named meaning" }
  else
    'Ok checked
in
let Comparison = _custom_contract "Comparison" _validate_comparison in
let ClaimBoundary = {
  runtime_unit_algebra | FalseOnly,
  evaluator_correctness | FalseOnly,
  physics_validity | FalseOnly,
  cross_language_equivalence | FalseOnly,
}
in
let QuantitySpecificationContract = QuantitySpecification in
let QuantityValueContract = QuantityValue in
let NegationContract = Negation in
let AdditionContract = Addition in
let SubstitutionContract = Substitution in
let ConversionContract = Conversion in
let ComparisonContract = Comparison in
let ClaimBoundaryContract = ClaimBoundary in
{
  QuantitySpecification = QuantitySpecificationContract,
  QuantityValue = QuantityValueContract,
  Negation = NegationContract,
  Addition = AdditionContract,
  Substitution = SubstitutionContract,
  Conversion = ConversionContract,
  Comparison = ComparisonContract,
  ClaimBoundary = ClaimBoundaryContract,
}
