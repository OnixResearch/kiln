//! Integer corpus ownership boundary.

mod ops;

pub use ops::{
    AdmittedCorpusCase, ArithmeticRule, CorpusCaseDraft, CorpusError, CorpusLimits, CorpusOutput,
    CorpusOutputDraft, CorpusWorkload, StencilBoundary, admit_corpus_case, admit_corpus_output,
    evaluate_corpus,
};
