//! Positive and negative deterministic accelerator corpus tests.

// r[verify onix.differential_harness.corpus.admission]
// r[verify onix.differential_harness.corpus.admission.valid]
// r[verify onix.differential_harness.corpus.admission.invalid]
// r[verify onix.differential_harness.corpus.semantics]
// r[verify onix.differential_harness.corpus.semantics.stencil]
// r[verify onix.differential_harness.corpus.semantics.matrix]
// r[verify onix.differential_harness.corpus.semantics.reduction]
// r[verify onix.differential_harness.corpus.canonical_output]
// r[verify onix.differential_harness.corpus.canonical_output.equal]
// r[verify onix.differential_harness.corpus.canonical_output.drift]
const MATRIX_DIMENSION: u32 = 4;
const MATRIX_TILE_SIZE: u32 = 2;
const MAXIMUM_DIMENSION: u32 = 16;
const MAXIMUM_INPUT_ELEMENTS: u32 = 64;
const MAXIMUM_OUTPUT_ELEMENTS: u32 = 64;
const REDUCTION_ELEMENT_COUNT: u32 = 3;
const EQUAL_REDUCTION_ELEMENT_COUNT: u32 = 2;
const WRONG_CASE_BYTE: u8 = 9;
const IDENTITY_BYTE_COUNT: usize = 32;
const STENCIL_INPUT: [u32; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
const STENCIL_OUTPUT: [u32; 16] = [
    8, 12, 16, 15, 21, 30, 35, 31, 37, 50, 55, 47, 36, 52, 56, 43,
];
const MATRIX_LEFT: [u32; 16] = STENCIL_INPUT;
const MATRIX_RIGHT: [u32; 16] = [1, 2, 0, 1, 0, 1, 2, 1, 1, 0, 1, 2, 2, 1, 0, 1];
const MATRIX_OUTPUT: [u32; 16] = [12, 8, 7, 13, 28, 24, 19, 33, 44, 40, 31, 53, 60, 56, 43, 73];
const REDUCTION_INPUT: [u32; 3] = [u32::MAX, 1, 2];
const REDUCTION_OUTPUT: [u32; 1] = [2];
const FIRST_EQUAL_REDUCTION_INPUT: [u32; 2] = [1, 2];
const SECOND_EQUAL_REDUCTION_INPUT: [u32; 2] = [0, 3];

fn limits()
-> Result<differential_execution_core::CorpusLimits, differential_execution_core::CorpusError> {
    differential_execution_core::CorpusLimits::new(
        MAXIMUM_DIMENSION,
        MAXIMUM_INPUT_ELEMENTS,
        MAXIMUM_OUTPUT_ELEMENTS,
    )
}

fn stencil_draft() -> differential_execution_core::CorpusCaseDraft {
    differential_execution_core::CorpusCaseDraft {
        workload: differential_execution_core::CorpusWorkload::Stencil2d {
            rows: MATRIX_DIMENSION,
            columns: MATRIX_DIMENSION,
            boundary: differential_execution_core::StencilBoundary::Zero,
            arithmetic: differential_execution_core::ArithmeticRule::WrappingU32,
        },
        left: STENCIL_INPUT.to_vec(),
        right: Vec::new(),
    }
}

fn matrix_draft() -> differential_execution_core::CorpusCaseDraft {
    differential_execution_core::CorpusCaseDraft {
        workload: differential_execution_core::CorpusWorkload::TiledMatrixMultiply {
            rows: MATRIX_DIMENSION,
            shared: MATRIX_DIMENSION,
            columns: MATRIX_DIMENSION,
            tile_size: MATRIX_TILE_SIZE,
            arithmetic: differential_execution_core::ArithmeticRule::WrappingU32,
        },
        left: MATRIX_LEFT.to_vec(),
        right: MATRIX_RIGHT.to_vec(),
    }
}

fn equal_reduction_draft(input: [u32; 2]) -> differential_execution_core::CorpusCaseDraft {
    differential_execution_core::CorpusCaseDraft {
        workload: differential_execution_core::CorpusWorkload::Reduction {
            element_count: EQUAL_REDUCTION_ELEMENT_COUNT,
            arithmetic: differential_execution_core::ArithmeticRule::WrappingU32,
        },
        left: input.to_vec(),
        right: Vec::new(),
    }
}

fn reduction_draft() -> differential_execution_core::CorpusCaseDraft {
    differential_execution_core::CorpusCaseDraft {
        workload: differential_execution_core::CorpusWorkload::Reduction {
            element_count: REDUCTION_ELEMENT_COUNT,
            arithmetic: differential_execution_core::ArithmeticRule::WrappingU32,
        },
        left: REDUCTION_INPUT.to_vec(),
        right: Vec::new(),
    }
}

fn evaluate(
    draft: differential_execution_core::CorpusCaseDraft,
) -> Result<
    (
        differential_execution_core::AdmittedCorpusCase,
        differential_execution_core::CorpusOutput,
    ),
    differential_execution_core::CorpusError,
> {
    let case = differential_execution_core::admit_corpus_case(draft, limits()?)?;
    let output = differential_execution_core::evaluate_corpus(&case)?;
    Ok((case, output))
}

#[test]
fn all_workloads_have_exact_deterministic_outputs()
-> Result<(), differential_execution_core::CorpusError> {
    let (_stencil_case, stencil) = evaluate(stencil_draft())?;
    assert_eq!(stencil.values(), STENCIL_OUTPUT);

    let (_matrix_case, matrix) = evaluate(matrix_draft())?;
    assert_eq!(matrix.values(), MATRIX_OUTPUT);

    let (_reduction_case, reduction) = evaluate(reduction_draft())?;
    assert_eq!(reduction.values(), REDUCTION_OUTPUT);
    Ok(())
}

#[test]
fn equal_cases_and_outputs_are_stable_and_value_drift_is_visible()
-> Result<(), differential_execution_core::CorpusError> {
    let (first_case, first_output) = evaluate(stencil_draft())?;
    let (second_case, second_output) = evaluate(stencil_draft())?;
    assert_eq!(first_case.identity(), second_case.identity());
    assert_eq!(
        first_output.canonical_bytes(),
        second_output.canonical_bytes()
    );

    let mut changed = stencil_draft();
    let first_value = changed
        .left
        .first_mut()
        .ok_or(differential_execution_core::CorpusError::Invariant)?;
    *first_value = first_value.wrapping_add(1);
    let (changed_case, changed_output) = evaluate(changed)?;
    assert_ne!(first_case.identity(), changed_case.identity());
    assert_ne!(
        first_output.canonical_bytes(),
        changed_output.canonical_bytes()
    );
    Ok(())
}

#[test]
fn equal_values_from_different_cases_have_different_canonical_bytes()
-> Result<(), differential_execution_core::CorpusError> {
    let (first_case, first_output) = evaluate(equal_reduction_draft(FIRST_EQUAL_REDUCTION_INPUT))?;
    let (second_case, second_output) =
        evaluate(equal_reduction_draft(SECOND_EQUAL_REDUCTION_INPUT))?;
    assert_eq!(first_output.values(), second_output.values());
    assert_ne!(first_case.identity(), second_case.identity());
    assert_ne!(
        first_output.canonical_bytes(),
        second_output.canonical_bytes()
    );
    Ok(())
}

#[test]
fn malformed_shapes_tiles_and_bounds_fail_before_evaluation()
-> Result<(), differential_execution_core::CorpusError> {
    let mut zero_dimension = stencil_draft();
    zero_dimension.workload = differential_execution_core::CorpusWorkload::Stencil2d {
        rows: 0,
        columns: MATRIX_DIMENSION,
        boundary: differential_execution_core::StencilBoundary::Zero,
        arithmetic: differential_execution_core::ArithmeticRule::WrappingU32,
    };
    assert_eq!(
        differential_execution_core::admit_corpus_case(zero_dimension, limits()?),
        Err(differential_execution_core::CorpusError::ZeroDimension)
    );

    let mut wrong_values_count = stencil_draft();
    assert!(wrong_values_count.left.pop().is_some());
    assert_eq!(
        differential_execution_core::admit_corpus_case(wrong_values_count, limits()?),
        Err(differential_execution_core::CorpusError::LeftInputLength)
    );

    let mut unexpected_right = reduction_draft();
    unexpected_right.right.push(1);
    assert_eq!(
        differential_execution_core::admit_corpus_case(unexpected_right, limits()?),
        Err(differential_execution_core::CorpusError::UnexpectedRightInput)
    );

    let mut invalid_tile = matrix_draft();
    invalid_tile.workload = differential_execution_core::CorpusWorkload::TiledMatrixMultiply {
        rows: MATRIX_DIMENSION,
        shared: MATRIX_DIMENSION,
        columns: MATRIX_DIMENSION,
        tile_size: REDUCTION_ELEMENT_COUNT,
        arithmetic: differential_execution_core::ArithmeticRule::WrappingU32,
    };
    assert_eq!(
        differential_execution_core::admit_corpus_case(invalid_tile, limits()?),
        Err(differential_execution_core::CorpusError::TileSize)
    );

    let restrictive_input_bounds = differential_execution_core::CorpusLimits::new(
        MAXIMUM_DIMENSION,
        REDUCTION_ELEMENT_COUNT,
        MAXIMUM_OUTPUT_ELEMENTS,
    )?;
    assert_eq!(
        differential_execution_core::admit_corpus_case(stencil_draft(), restrictive_input_bounds),
        Err(differential_execution_core::CorpusError::InputLimit)
    );
    Ok(())
}

#[test]
fn external_outputs_require_the_exact_case_shape_and_length()
-> Result<(), differential_execution_core::CorpusError> {
    let (case, output) = evaluate(reduction_draft())?;
    let wrong_case = differential_execution_core::CorpusOutputDraft {
        case: differential_execution_core::Identity::from_bytes(
            [WRONG_CASE_BYTE; IDENTITY_BYTE_COUNT],
        ),
        rows: output.rows(),
        columns: output.columns(),
        values: output.values().to_vec(),
    };
    assert_eq!(
        differential_execution_core::admit_corpus_output(&case, wrong_case),
        Err(differential_execution_core::CorpusError::OutputCase)
    );

    let wrong_shape = differential_execution_core::CorpusOutputDraft {
        case: case.identity(),
        rows: MATRIX_TILE_SIZE,
        columns: output.columns(),
        values: output.values().to_vec(),
    };
    assert_eq!(
        differential_execution_core::admit_corpus_output(&case, wrong_shape),
        Err(differential_execution_core::CorpusError::OutputShape)
    );

    let wrong_values_count = differential_execution_core::CorpusOutputDraft {
        case: case.identity(),
        rows: output.rows(),
        columns: output.columns(),
        values: Vec::new(),
    };
    assert_eq!(
        differential_execution_core::admit_corpus_output(&case, wrong_values_count),
        Err(differential_execution_core::CorpusError::OutputLength)
    );
    Ok(())
}
