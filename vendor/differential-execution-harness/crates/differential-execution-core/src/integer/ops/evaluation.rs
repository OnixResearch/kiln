//! Deterministic wrapping arithmetic for admitted integer workloads.

#[derive(Clone, Copy)]
struct GridShape {
    rows: usize,
    columns: usize,
}

#[derive(Clone, Copy)]
struct MatrixShape {
    rows: usize,
    shared: usize,
    columns: usize,
    tile_size: usize,
}

struct MatrixInputs<'value> {
    left: &'value [u32],
    right: &'value [u32],
    shape: MatrixShape,
}

#[derive(Clone, Copy)]
struct Position {
    row: usize,
    column: usize,
    columns: usize,
}

/// Evaluates one admitted workload with deterministic wrapping `u32` arithmetic.
// r[impl onix.differential_harness.corpus.semantics]
pub fn evaluate_corpus(
    case: &super::AdmittedCorpusCase,
) -> Result<super::CorpusOutput, super::CorpusError> {
    debug_assert!(!case.left.is_empty());
    debug_assert!(case.output_rows > 0);
    let values = match case.workload {
        super::CorpusWorkload::Stencil2d { rows, columns, .. } => stencil(
            &case.left,
            GridShape {
                rows: to_usize(rows)?,
                columns: to_usize(columns)?,
            },
        )?,
        super::CorpusWorkload::TiledMatrixMultiply {
            rows,
            shared,
            columns,
            tile_size,
            ..
        } => matrix(MatrixInputs {
            left: &case.left,
            right: &case.right,
            shape: MatrixShape {
                rows: to_usize(rows)?,
                shared: to_usize(shared)?,
                columns: to_usize(columns)?,
                tile_size: to_usize(tile_size)?,
            },
        })?,
        super::CorpusWorkload::Reduction { .. } => reduction(&case.left),
    };
    let output = super::CorpusOutputDraft {
        case: case.identity,
        rows: case.output_rows,
        columns: case.output_columns,
        values,
    };
    super::admission::admit_corpus_output(case, output)
}

fn stencil(input: &[u32], shape: GridShape) -> Result<alloc::vec::Vec<u32>, super::CorpusError> {
    let output_count = shape
        .rows
        .checked_mul(shape.columns)
        .ok_or(super::CorpusError::Invariant)?;
    let mut output = alloc::vec::Vec::with_capacity(output_count);
    for row in 0..shape.rows {
        for column in 0..shape.columns {
            let position = Position {
                row,
                column,
                columns: shape.columns,
            };
            output.push(stencil_value(input, shape, position)?);
        }
    }
    debug_assert_eq!(output.len(), output_count);
    Ok(output)
}

fn stencil_value(
    input: &[u32],
    shape: GridShape,
    position: Position,
) -> Result<u32, super::CorpusError> {
    debug_assert!(position.row < shape.rows);
    debug_assert!(position.column < shape.columns);
    let index = matrix_index(position)?;
    let mut value = required_value(input, index)?;
    if position.row > 0 {
        let above = index
            .checked_sub(shape.columns)
            .ok_or(super::CorpusError::Invariant)?;
        value = value.wrapping_add(required_value(input, above)?);
    }
    let next_row = position
        .row
        .checked_add(1)
        .ok_or(super::CorpusError::Invariant)?;
    if next_row < shape.rows {
        let below = index
            .checked_add(shape.columns)
            .ok_or(super::CorpusError::Invariant)?;
        value = value.wrapping_add(required_value(input, below)?);
    }
    if position.column > 0 {
        let left = index.checked_sub(1).ok_or(super::CorpusError::Invariant)?;
        value = value.wrapping_add(required_value(input, left)?);
    }
    let next_column = position
        .column
        .checked_add(1)
        .ok_or(super::CorpusError::Invariant)?;
    if next_column < shape.columns {
        let right = index.checked_add(1).ok_or(super::CorpusError::Invariant)?;
        value = value.wrapping_add(required_value(input, right)?);
    }
    debug_assert!(index < input.len());
    Ok(value)
}

fn matrix(input: MatrixInputs<'_>) -> Result<alloc::vec::Vec<u32>, super::CorpusError> {
    let output_count = input
        .shape
        .rows
        .checked_mul(input.shape.columns)
        .ok_or(super::CorpusError::Invariant)?;
    let mut output = alloc::vec![0; output_count];
    for row in 0..input.shape.rows {
        for column in 0..input.shape.columns {
            let sum = matrix_value(
                &input,
                Position {
                    row,
                    column,
                    columns: input.shape.columns,
                },
            )?;
            let output_index = matrix_index(Position {
                row,
                column,
                columns: input.shape.columns,
            })?;
            let slot = output
                .get_mut(output_index)
                .ok_or(super::CorpusError::Invariant)?;
            *slot = sum;
        }
    }
    debug_assert!(output_count > 0);
    debug_assert_eq!(output.len(), output_count);
    Ok(output)
}

fn matrix_value(input: &MatrixInputs<'_>, position: Position) -> Result<u32, super::CorpusError> {
    debug_assert!(input.shape.tile_size > 0);
    let mut sum = 0_u32;
    let mut tile_start = 0_usize;
    while tile_start < input.shape.shared {
        let tile_end = tile_start
            .checked_add(input.shape.tile_size)
            .ok_or(super::CorpusError::Invariant)?;
        for inner in tile_start..tile_end {
            let left_index = matrix_index(Position {
                row: position.row,
                column: inner,
                columns: input.shape.shared,
            })?;
            let right_index = matrix_index(Position {
                row: inner,
                column: position.column,
                columns: input.shape.columns,
            })?;
            let product = required_value(input.left, left_index)?
                .wrapping_mul(required_value(input.right, right_index)?);
            sum = sum.wrapping_add(product);
        }
        tile_start = tile_end;
    }
    debug_assert_eq!(tile_start, input.shape.shared);
    Ok(sum)
}

fn reduction(input: &[u32]) -> alloc::vec::Vec<u32> {
    let mut sum = 0_u32;
    for value in input {
        sum = sum.wrapping_add(*value);
    }
    alloc::vec![sum]
}

fn matrix_index(position: Position) -> Result<usize, super::CorpusError> {
    position
        .row
        .checked_mul(position.columns)
        .and_then(|base| base.checked_add(position.column))
        .ok_or(super::CorpusError::Invariant)
}

fn required_value(values: &[u32], index: usize) -> Result<u32, super::CorpusError> {
    values
        .get(index)
        .copied()
        .ok_or(super::CorpusError::Invariant)
}

fn to_usize(value: u32) -> Result<usize, super::CorpusError> {
    usize::try_from(value).map_err(|_| super::CorpusError::Invariant)
}
