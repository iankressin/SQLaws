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

    #[error("solver returned unknown: {reason}")]
    SolverUnknown { reason: String },
}

impl SolverError {
    pub(crate) fn invariant(detail: impl Into<String>) -> Self {
        Self::InternalInvariant { detail: detail.into() }
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use sqlws_ir::{IrError, RelationName, SqlType, TableQualifier};

    use super::SolverError;

    #[test]
    fn ir_error_converts_and_chains_source() {
        let ir_error =
            IrError::UnknownTable(TableQualifier::unqualified(RelationName::new("orders")));
        let solver_error: SolverError = ir_error.clone().into();
        assert_eq!(solver_error, SolverError::Ir(ir_error));
        assert_eq!(solver_error.to_string(), "unknown table `orders`");
        assert!(solver_error.source().is_some());
    }

    #[test]
    fn variants_format_readable_messages() {
        let invariant = SolverError::invariant("missing text literal");
        assert_eq!(
            invariant.to_string(),
            "internal solver invariant violated: missing text literal"
        );

        assert_eq!(SolverError::ModelMissing.to_string(), "solver reported SAT without a model");

        let eval_failed = SolverError::ModelEvaluationFailed { symbol: String::from("r0_c0") };
        assert_eq!(eval_failed.to_string(), "failed to evaluate model symbol `r0_c0`");

        let parse_failed = SolverError::IntegerParseFailed { raw: String::from("abc") };
        assert_eq!(parse_failed.to_string(), "failed to parse integer value `abc` from model");

        let out_of_domain = SolverError::ValueOutOfDomain {
            symbol: String::from("t[0].d.val"),
            ty: SqlType::Date,
            raw: -1,
        };
        assert_eq!(
            out_of_domain.to_string(),
            "model value `-1` for `t[0].d.val` is outside the DATE value domain"
        );

        let real_failed = SolverError::RealParseFailed { raw: String::from("(root-obj x 1)") };
        assert_eq!(
            real_failed.to_string(),
            "failed to parse real value `(root-obj x 1)` from model"
        );

        let bad_kind = SolverError::NumericKindOutOfDomain { raw: 7 };
        assert_eq!(
            bad_kind.to_string(),
            "model numeric kind `7` is not one of -Infinity, finite, Infinity or NaN"
        );

        let unknown = SolverError::SolverUnknown { reason: String::from("timeout") };
        assert_eq!(unknown.to_string(), "solver returned unknown: timeout");
    }
}
