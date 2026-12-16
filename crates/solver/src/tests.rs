use std::error::Error as _;

use crate::test_support::*;
use crate::{SolverError, dump_smt2, verify};

fn is_null(name: &str) -> ScalarExpression {
    un(UnaryOp::IsNull, col(name))
}

fn claim(text: &str, table: &str, predicate: ScalarExpression) -> Claim {
    let rows = filter(scan(table), predicate);
    let says = Message(vec![Piece::Text(text.to_owned())]);
    let label =
        ClaimLabel { law: LawName::new(text), text: text.to_owned(), part_of: None, on: None };
    Claim { label, probes: vec![Probe { rows, says }] }
}

fn spec(axioms: Vec<Claim>, laws: Vec<Claim>) -> VerificationSpec {
    let catalog = catalog([("t", vec![column_def("a", SqlType::Int, true)])]);
    let max_bound = VerificationBound::new(2).expect("2 is non-zero");
    VerificationSpec { catalog, axioms, laws, max_bound }
}

#[test]
fn verify_returns_one_result_per_law_in_order_after_axioms_and_dump_smt2_validates_claims() {
    let never = bin(BinaryOp::And, is_null("a"), un(UnaryOp::IsNotNull, col("a")));
    let laws = vec![
        claim("first", "t", is_null("a")),
        claim("second", "t", never),
        claim("third", "t", is_null("a")),
    ];
    let results = verify(&scan("t"), &spec(vec![], laws)).expect("verifies");
    let labels: Vec<&str> = results.iter().map(|result| result.label.text.as_str()).collect();
    assert_eq!(labels, ["first", "second", "third"]);
    let witness_cells = |outcome: &Outcome| match outcome {
        Outcome::Violated { witness, .. } => Some(witness.row.cells.clone()),
        Outcome::Proven { .. } => None,
    };
    let cells: Vec<_> = results.iter().map(|result| witness_cells(&result.outcome)).collect();
    assert_eq!(cells, [Some(vec![CellValue::Null]), None, Some(vec![CellValue::Null])]);
    let ghost = claim("ghost", "ghost", is_null("a"));
    let axiom_first = spec(vec![ghost.clone()], vec![claim("missing", "t", is_null("missing"))]);
    let checked_axiom = verify(&scan("t"), &axiom_first).map(|_| ());
    let empty = spec(vec![], vec![]);
    let dumped = dump_smt2(&scan("t"), &empty, &ghost, VerificationBound::MIN).map(|_| ());
    for result in [checked_axiom, dumped] {
        let unknown = matches!(result, Err(SolverError::Ir(IrError::UnknownTable(_))));
        assert!(unknown, "unexpected result: {result:?}");
    }
    let law = claim("law", "t", is_null("a"));
    let missing_plan = dump_smt2(&scan("nonexistent"), &empty, &law, VerificationBound::MIN);
    let missing = IrError::UnknownTable(TableName::public("nonexistent").qualifier());
    assert_eq!(missing_plan, Err(SolverError::Ir(missing)));
    let mut duplicated = empty;
    let x_twice = vec![column_def("x", SqlType::Int, false); 2];
    duplicated.catalog.tables.insert(TableName::public("extra"), TableSchema { columns: x_twice });
    let duplicate_columns = dump_smt2(&scan("t"), &duplicated, &law, VerificationBound::MIN);
    assert_eq!(
        duplicate_columns,
        Err(SolverError::Ir(IrError::DuplicateColumnName(ColumnName::new("x"))))
    );
}

#[test]
fn ir_errors_convert_and_chain_and_every_variant_formats_a_readable_message() {
    let ir_error = IrError::UnknownTable(TableQualifier::unqualified(RelationName::new("orders")));
    let solver_error: SolverError = ir_error.clone().into();
    assert_eq!(solver_error, SolverError::Ir(ir_error));
    assert!(solver_error.source().is_some());
    let out_of_domain = SolverError::ValueOutOfDomain {
        symbol: "t[0].d.val".to_owned(),
        ty: SqlType::Date,
        raw: -1,
    };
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
        (out_of_domain, "model value `-1` for `t[0].d.val` is outside the DATE value domain"),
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
