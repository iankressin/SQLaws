use sqlws_ir::{IrError, SqlType};

pub(crate) type Result<T, E = SolverError> = std::result::Result<T, E>;

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum SolverError {
    #[error("text pattern domain exceeds the verifier's resource limit")]
    PatternLimit,

    #[error("{0}")]
    Ir(#[from] IrError),

    #[error("internal solver invariant violated: {detail}")]
    InternalInvariant { detail: String },

    #[error("solver reported SAT without a model")]
    ModelMissing,

    #[error("failed to evaluate model symbol `{symbol}`")]
    ModelEvaluationFailed { symbol: String },

    #[error("failed to parse integer value `{raw}` from model")]
    IntegerParseFailed { raw: String },

    #[error("model value `{raw}` for `{symbol}` is outside the {ty} value domain")]
    ValueOutOfDomain { symbol: String, ty: SqlType, raw: i128 },

    #[error("failed to parse real value `{raw}` from model")]
    RealParseFailed { raw: String },

    #[error("model numeric kind `{raw}` is not one of -Infinity, finite, Infinity or NaN")]
    NumericKindOutOfDomain { raw: i128 },

    #[error("inconclusive: {reason}")]
    Inconclusive { reason: String },

    #[error("solver returned unknown: {reason}")]
    SolverUnknown { reason: String },
}

impl SolverError {
    pub(crate) fn invariant(detail: impl Into<String>) -> Self {
        Self::InternalInvariant { detail: detail.into() }
    }
}
