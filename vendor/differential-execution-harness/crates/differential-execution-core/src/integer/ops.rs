//! Bounded deterministic integer workloads for differential accelerator execution.

mod admission;
mod encoding;
mod evaluation;

pub use admission::{admit_corpus_case, admit_corpus_output};
pub use evaluation::evaluate_corpus;

pub(super) const CASE_IDENTITY_DOMAIN: &[u8] = b"differential-execution.corpus-case.v1";
pub(super) const OUTPUT_IDENTITY_DOMAIN: &[u8] = b"differential-execution.corpus-output.v1";
pub(super) const OUTPUT_SCHEMA_BYTES: &[u8] = b"differential-execution.corpus-output-schema.v1";
pub(super) const STENCIL_TAG: u8 = 1;
pub(super) const MATRIX_TAG: u8 = 2;
pub(super) const REDUCTION_TAG: u8 = 3;
pub(super) const WRAPPING_U32_TAG: u8 = 1;
pub(super) const ZERO_BOUNDARY_TAG: u8 = 1;
pub(super) const U32_BYTE_COUNT: usize = core::mem::size_of::<u32>();
pub(super) const OUTPUT_U32_FIELD_COUNT: usize = 3;

/// Integer arithmetic rule for a corpus workload.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArithmeticRule {
    /// Every operation uses modulo-two-to-the-power-of-32 arithmetic.
    WrappingU32,
}

/// Boundary rule for a stencil workload.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StencilBoundary {
    /// Every neighbor outside the admitted domain contributes zero.
    Zero,
}

/// One supported deterministic corpus workload.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CorpusWorkload {
    /// A row-major two-dimensional five-point stencil.
    Stencil2d {
        /// Row count.
        rows: u32,
        /// Column count.
        columns: u32,
        /// Boundary rule.
        boundary: StencilBoundary,
        /// Arithmetic rule.
        arithmetic: ArithmeticRule,
    },
    /// Row-major tiled matrix multiplication.
    TiledMatrixMultiply {
        /// Output and left-matrix row count.
        rows: u32,
        /// Left-matrix column and right-matrix row count.
        shared: u32,
        /// Output and right-matrix column count.
        columns: u32,
        /// Exact tile size that divides every matrix dimension.
        tile_size: u32,
        /// Arithmetic rule.
        arithmetic: ArithmeticRule,
    },
    /// Ordered vector reduction to one scalar.
    Reduction {
        /// Input element count.
        element_count: u32,
        /// Arithmetic rule.
        arithmetic: ArithmeticRule,
    },
}

/// Explicit bounds for corpus admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CorpusLimits {
    pub(super) maximum_dimension: u32,
    pub(super) maximum_input_elements: u32,
    pub(super) maximum_output_elements: u32,
}

impl CorpusLimits {
    /// Creates nonzero corpus limits.
    pub const fn new(
        maximum_dimension: u32,
        maximum_input_elements: u32,
        maximum_output_elements: u32,
    ) -> Result<Self, CorpusError> {
        if maximum_dimension == 0 {
            return Err(CorpusError::ZeroBound);
        }
        if maximum_input_elements == 0 {
            return Err(CorpusError::ZeroBound);
        }
        if maximum_output_elements == 0 {
            return Err(CorpusError::ZeroBound);
        }
        Ok(Self {
            maximum_dimension,
            maximum_input_elements,
            maximum_output_elements,
        })
    }

    /// Returns the largest admitted dimension.
    #[must_use]
    pub const fn maximum_dimension(self) -> u32 {
        self.maximum_dimension
    }

    /// Returns the largest admitted total input element count.
    #[must_use]
    pub const fn maximum_input_elements(self) -> u32 {
        self.maximum_input_elements
    }

    /// Returns the largest admitted output element count.
    #[must_use]
    pub const fn maximum_output_elements(self) -> u32 {
        self.maximum_output_elements
    }
}

/// One corpus case before shape and bound admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CorpusCaseDraft {
    /// Selected workload and exact rules.
    pub workload: CorpusWorkload,
    /// Primary row-major input values.
    pub left: alloc::vec::Vec<u32>,
    /// Secondary row-major input values for matrix multiplication.
    pub right: alloc::vec::Vec<u32>,
}

/// One admitted identity-bound corpus case.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmittedCorpusCase {
    pub(super) identity: crate::digest::Identity,
    pub(super) workload: CorpusWorkload,
    pub(super) left: alloc::vec::Vec<u32>,
    pub(super) right: alloc::vec::Vec<u32>,
    pub(super) output_rows: u32,
    pub(super) output_columns: u32,
}

impl AdmittedCorpusCase {
    /// Returns the BLAKE3 identity of the workload, rules, shapes, and inputs.
    #[must_use]
    pub const fn identity(&self) -> crate::digest::Identity {
        self.identity
    }

    /// Returns the admitted workload.
    #[must_use]
    pub const fn workload(&self) -> CorpusWorkload {
        self.workload
    }

    /// Returns the primary input.
    #[must_use]
    pub fn left(&self) -> &[u32] {
        &self.left
    }

    /// Returns the matrix-only secondary input.
    #[must_use]
    pub fn right(&self) -> &[u32] {
        &self.right
    }

    /// Returns the output row count.
    #[must_use]
    pub const fn output_rows(&self) -> u32 {
        self.output_rows
    }

    /// Returns the output column count.
    #[must_use]
    pub const fn output_columns(&self) -> u32 {
        self.output_columns
    }
}

/// One corpus output before case and shape admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CorpusOutputDraft {
    /// Identity of the corpus case that produced the output.
    pub case: crate::digest::Identity,
    /// Row count of the logical output.
    pub rows: u32,
    /// Column count of the logical output.
    pub columns: u32,
    /// Ordered row-major output values.
    pub values: alloc::vec::Vec<u32>,
}

/// One admitted case-bound corpus output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CorpusOutput {
    pub(super) draft: CorpusOutputDraft,
    pub(super) workload: CorpusWorkload,
}

impl CorpusOutput {
    /// Returns the bound case identity.
    #[must_use]
    pub const fn case(&self) -> crate::digest::Identity {
        self.draft.case
    }

    /// Returns the output row count.
    #[must_use]
    pub const fn rows(&self) -> u32 {
        self.draft.rows
    }

    /// Returns the output column count.
    #[must_use]
    pub const fn columns(&self) -> u32 {
        self.draft.columns
    }

    /// Returns the ordered output values.
    #[must_use]
    pub fn values(&self) -> &[u32] {
        &self.draft.values
    }

    /// Returns canonical schema, workload, shape, and value bytes.
    pub fn canonical_bytes(&self) -> Result<alloc::vec::Vec<u8>, CorpusError> {
        encoding::canonical_output_bytes(self.workload, &self.draft)
    }

    /// Derives a BLAKE3 identity over the canonical output bytes.
    pub fn identity(&self) -> Result<crate::digest::Identity, CorpusError> {
        let canonical = self.canonical_bytes()?;
        crate::digest::Identity::derive(OUTPUT_IDENTITY_DOMAIN, &[&canonical])
            .map_err(CorpusError::Identity)
    }
}

/// Corpus admission or evaluation failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CorpusError {
    /// One configured limit is zero.
    ZeroBound,
    /// One workload dimension is zero.
    ZeroDimension,
    /// One dimension exceeds its admitted limit.
    DimensionLimit,
    /// Total input elements exceed their admitted limit.
    InputLimit,
    /// Output elements exceed their admitted limit.
    OutputLimit,
    /// Checked shape arithmetic overflowed.
    ShapeOverflow,
    /// The primary input length differs from its workload shape.
    LeftInputLength,
    /// The secondary input length differs from its matrix shape.
    RightInputLength,
    /// A non-matrix workload supplied a secondary input.
    UnexpectedRightInput,
    /// The tile size is zero or does not divide every matrix dimension.
    TileSize,
    /// An external output names another case.
    OutputCase,
    /// An output shape differs from the admitted case.
    OutputShape,
    /// An output value count differs from its shape.
    OutputLength,
    /// A supposedly admitted internal index was not available.
    Invariant,
    /// Identity framing failed.
    Identity(crate::digest::IdentityError),
}

pub(super) struct Shape {
    pub(super) left: u32,
    pub(super) right: u32,
    pub(super) output: u32,
    pub(super) output_rows: u32,
    pub(super) output_columns: u32,
}
