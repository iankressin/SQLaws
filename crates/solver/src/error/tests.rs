use std::error::Error as _;

use sqlws_ir::{IrError, RelationName, SqlType, TableQualifier};

use super::SolverError;

#[test]
fn ir_errors_convert_and_chain_and_every_variant_formats_a_readable_message() {
    let ir_error = IrError::UnknownTable(TableQualifier::unqualified(RelationName::new("orders")));
    let solver_error: SolverError = ir_error.clone().into();
    assert_eq!(solver_error, SolverError::Ir(ir_error));
    assert!(solver_error.source().is_some());
    for (error, message) in [
        (solver_error, "unknown table `orders`"),
        (
            SolverError::invariant("missing text literal"),
            "internal solver invariant violated: missing text literal",
        ),
        (SolverError::ModelMissing, "solver reported SAT without a model"),
        (
            SolverError::ModelEvaluationFailed { symbol: "r0_c0".to_owned() },
            "failed to evaluate model symbol `r0_c0`",
        ),
        (
            SolverError::IntegerParseFailed { raw: "abc".to_owned() },
            "failed to parse integer value `abc` from model",
        ),
        (
            SolverError::ValueOutOfDomain {
                symbol: "t[0].d.val".into(),
                ty: SqlType::Date,
                raw: -1,
            },
            "model value `-1` for `t[0].d.val` is outside the DATE value domain",
        ),
        (
            SolverError::RealParseFailed { raw: "(root-obj x 1)".to_owned() },
            "failed to parse real value `(root-obj x 1)` from model",
        ),
        (
            SolverError::NumericKindOutOfDomain { raw: 7 },
            "model numeric kind `7` is not one of -Infinity, finite, Infinity or NaN",
        ),
        (
            SolverError::SolverUnknown { reason: "timeout".to_owned() },
            "solver returned unknown: timeout",
        ),
    ] {
        assert_eq!(error.to_string(), message);
    }
}
