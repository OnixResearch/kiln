//! Shape, bound, identity, and output admission for integer workloads.

struct Dimensions {
    first: u32,
    second: u32,
}

struct GridDimensions {
    rows: u32,
    columns: u32,
    maximum: u32,
}

struct MatrixDimensions {
    rows: u32,
    shared: u32,
    columns: u32,
    tile_size: u32,
    maximum: u32,
}

struct DimensionBound {
    value: u32,
    maximum: u32,
}

struct Division {
    dividend: u32,
    divisor: u32,
}

/// Admits exact workload shapes, inputs, limits, and identity.
// r[impl onix.differential_harness.corpus.admission]
// r[impl onix.differential_harness.corpus.canonical_output]
pub fn admit_corpus_case(
    draft: super::CorpusCaseDraft,
    limits: super::CorpusLimits,
) -> Result<super::AdmittedCorpusCase, super::CorpusError> {
    let shape = workload_shape(draft.workload, limits)?;
    require_input_lengths(&draft, &shape)?;
    let identity = super::encoding::case_identity(&draft)?;
    let expected_left =
        usize::try_from(shape.left).map_err(|_| super::CorpusError::ShapeOverflow)?;
    let expected_right =
        usize::try_from(shape.right).map_err(|_| super::CorpusError::ShapeOverflow)?;
    debug_assert_eq!(draft.left.len(), expected_left);
    debug_assert_eq!(draft.right.len(), expected_right);
    Ok(super::AdmittedCorpusCase {
        identity,
        workload: draft.workload,
        left: draft.left,
        right: draft.right,
        output_rows: shape.output_rows,
        output_columns: shape.output_columns,
    })
}

/// Admits an externally evaluated output against one exact corpus case.
pub fn admit_corpus_output(
    case: &super::AdmittedCorpusCase,
    draft: super::CorpusOutputDraft,
) -> Result<super::CorpusOutput, super::CorpusError> {
    if draft.case != case.identity {
        return Err(super::CorpusError::OutputCase);
    }
    if draft.rows != case.output_rows {
        return Err(super::CorpusError::OutputShape);
    }
    if draft.columns != case.output_columns {
        return Err(super::CorpusError::OutputShape);
    }
    let expected = checked_product(Dimensions {
        first: draft.rows,
        second: draft.columns,
    })?;
    let actual = u32::try_from(draft.values.len()).map_err(|_| super::CorpusError::OutputLength)?;
    if actual != expected {
        return Err(super::CorpusError::OutputLength);
    }
    debug_assert_eq!(draft.case, case.identity);
    debug_assert_eq!(actual, expected);
    Ok(super::CorpusOutput {
        draft,
        workload: case.workload,
    })
}

fn workload_shape(
    workload: super::CorpusWorkload,
    limits: super::CorpusLimits,
) -> Result<super::Shape, super::CorpusError> {
    let shape = match workload {
        super::CorpusWorkload::Stencil2d { rows, columns, .. } => stencil_shape(GridDimensions {
            rows,
            columns,
            maximum: limits.maximum_dimension,
        })?,
        super::CorpusWorkload::TiledMatrixMultiply {
            rows,
            shared,
            columns,
            tile_size,
            ..
        } => matrix_shape(MatrixDimensions {
            rows,
            shared,
            columns,
            tile_size,
            maximum: limits.maximum_dimension,
        })?,
        super::CorpusWorkload::Reduction { element_count, .. } => {
            reduction_shape(DimensionBound {
                value: element_count,
                maximum: limits.maximum_dimension,
            })?
        }
    };
    let input_count = shape
        .left
        .checked_add(shape.right)
        .ok_or(super::CorpusError::ShapeOverflow)?;
    if input_count > limits.maximum_input_elements {
        return Err(super::CorpusError::InputLimit);
    }
    if shape.output > limits.maximum_output_elements {
        return Err(super::CorpusError::OutputLimit);
    }
    debug_assert!(input_count > 0);
    debug_assert!(shape.output > 0);
    Ok(shape)
}

fn stencil_shape(dimensions: GridDimensions) -> Result<super::Shape, super::CorpusError> {
    require_dimension(DimensionBound {
        value: dimensions.rows,
        maximum: dimensions.maximum,
    })?;
    require_dimension(DimensionBound {
        value: dimensions.columns,
        maximum: dimensions.maximum,
    })?;
    let elements = checked_product(Dimensions {
        first: dimensions.rows,
        second: dimensions.columns,
    })?;
    debug_assert!(dimensions.rows > 0);
    debug_assert!(dimensions.columns > 0);
    Ok(super::Shape {
        left: elements,
        right: 0,
        output: elements,
        output_rows: dimensions.rows,
        output_columns: dimensions.columns,
    })
}

fn matrix_shape(dimensions: MatrixDimensions) -> Result<super::Shape, super::CorpusError> {
    require_dimension(DimensionBound {
        value: dimensions.rows,
        maximum: dimensions.maximum,
    })?;
    require_dimension(DimensionBound {
        value: dimensions.shared,
        maximum: dimensions.maximum,
    })?;
    require_dimension(DimensionBound {
        value: dimensions.columns,
        maximum: dimensions.maximum,
    })?;
    if dimensions.tile_size == 0 {
        return Err(super::CorpusError::TileSize);
    }
    if !is_divisible(Division {
        dividend: dimensions.rows,
        divisor: dimensions.tile_size,
    }) {
        return Err(super::CorpusError::TileSize);
    }
    if !is_divisible(Division {
        dividend: dimensions.shared,
        divisor: dimensions.tile_size,
    }) {
        return Err(super::CorpusError::TileSize);
    }
    if !is_divisible(Division {
        dividend: dimensions.columns,
        divisor: dimensions.tile_size,
    }) {
        return Err(super::CorpusError::TileSize);
    }
    debug_assert!(dimensions.tile_size > 0);
    debug_assert!(is_divisible(Division {
        dividend: dimensions.shared,
        divisor: dimensions.tile_size,
    }));
    Ok(super::Shape {
        left: checked_product(Dimensions {
            first: dimensions.rows,
            second: dimensions.shared,
        })?,
        right: checked_product(Dimensions {
            first: dimensions.shared,
            second: dimensions.columns,
        })?,
        output: checked_product(Dimensions {
            first: dimensions.rows,
            second: dimensions.columns,
        })?,
        output_rows: dimensions.rows,
        output_columns: dimensions.columns,
    })
}

fn reduction_shape(bound: DimensionBound) -> Result<super::Shape, super::CorpusError> {
    require_dimension(DimensionBound {
        value: bound.value,
        maximum: bound.maximum,
    })?;
    Ok(super::Shape {
        left: bound.value,
        right: 0,
        output: 1,
        output_rows: 1,
        output_columns: 1,
    })
}

const fn is_divisible(division: Division) -> bool {
    match division.dividend.checked_rem(division.divisor) {
        Some(remainder) => remainder == 0,
        None => false,
    }
}

const fn require_dimension(bound: DimensionBound) -> Result<(), super::CorpusError> {
    if bound.value == 0 {
        return Err(super::CorpusError::ZeroDimension);
    }
    if bound.value > bound.maximum {
        return Err(super::CorpusError::DimensionLimit);
    }
    Ok(())
}

fn require_input_lengths(
    draft: &super::CorpusCaseDraft,
    shape: &super::Shape,
) -> Result<(), super::CorpusError> {
    let left = u32::try_from(draft.left.len()).map_err(|_| super::CorpusError::LeftInputLength)?;
    if left != shape.left {
        return Err(super::CorpusError::LeftInputLength);
    }
    let right =
        u32::try_from(draft.right.len()).map_err(|_| super::CorpusError::RightInputLength)?;
    if shape.right == 0 && right != 0 {
        return Err(super::CorpusError::UnexpectedRightInput);
    }
    if right != shape.right {
        return Err(super::CorpusError::RightInputLength);
    }
    Ok(())
}

fn checked_product(dimensions: Dimensions) -> Result<u32, super::CorpusError> {
    dimensions
        .first
        .checked_mul(dimensions.second)
        .ok_or(super::CorpusError::ShapeOverflow)
}
