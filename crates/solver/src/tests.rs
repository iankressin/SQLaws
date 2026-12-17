use std::error::Error as _;

use crate::test_support::*;
use crate::{SolverError, dump_smt2, verify};

fn claim(text: &str, table: &str, predicate: ScalarExpression) -> Claim {
    let rows = filter(scan(table), predicate);
    let says = Message(vec![Piece::Text(text.to_owned())]);
    let label =
        ClaimLabel { law: LawName::new(text), text: text.to_owned(), part_of: None, on: None };
    Claim { label, prerequisite: None, probes: vec![Probe { rows, says }] }
}

fn spec(axioms: Vec<Claim>, laws: Vec<Claim>) -> VerificationSpec {
    let catalog = tables(&[("t", "a int")]);
    VerificationSpec { catalog, axioms, laws, max_bound: bound(2) }
}

#[test]
fn verify_returns_one_result_per_law_in_order_after_axioms_and_dump_smt2_validates_claims() {
    let never = and(is_null(ucol("a")), is_not_null(ucol("a")));
    let laws = vec![
        claim("first", "t", is_null(ucol("a"))),
        claim("second", "t", never),
        claim("third", "t", is_null(ucol("a"))),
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
    let ghost = claim("ghost", "ghost", is_null(ucol("a")));
    let axiom_first =
        spec(vec![ghost.clone()], vec![claim("missing", "t", is_null(ucol("missing")))]);
    let checked_axiom = verify(&scan("t"), &axiom_first).map(|_| ());
    let empty = spec(vec![], vec![]);
    let dumped = dump_smt2(&scan("t"), &empty, &ghost, VerificationBound::MIN).map(|_| ());
    for result in [checked_axiom, dumped] {
        let unknown = matches!(result, Err(SolverError::Ir(IrError::UnknownTable(_))));
        assert!(unknown, "unexpected result: {result:?}");
    }
    let law = claim("law", "t", is_null(ucol("a")));
    let missing_plan = dump_smt2(&scan("nonexistent"), &empty, &law, VerificationBound::MIN);
    let missing = IrError::UnknownTable(TableName::public("nonexistent").qualifier());
    assert_eq!(missing_plan, Err(SolverError::Ir(missing)));
    let mut duplicated = empty;
    duplicated.catalog = tables(&[("t", "a int"), ("extra", "x int not null, x int not null")]);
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
        (SolverError::Inconclusive { reason: "ambiguous".to_owned() }, "inconclusive: ambiguous"),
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

#[test]
fn smt_dump_checks_axioms_and_only_the_requested_law() {
    let selected = claim("selected", "t", is_null(ucol("a")));
    let unrelated = claim("other", "missing", is_null(ucol("a")));
    let with_other = spec(vec![], vec![unrelated]);
    let dump = |spec: &VerificationSpec| dump_smt2(&scan("t"), spec, &selected, bound(2));
    assert!(dump(&with_other).is_ok());
    let mut assumption = selected.clone();
    assumption.prerequisite =
        Some(Prerequisite { reason: "depends on data".into(), probes: selected.probes.clone() });
    let conditional = spec(vec![assumption], vec![]);
    assert!(matches!(dump(&conditional), Err(SolverError::Ir(IrError::ConditionalAxiom { .. }))));
}

#[test]
fn validates_prerequisites_and_never_assumes_them_as_axioms() {
    let mut law = claim("test", "t", is_null(ucol("a")));
    let invalid = claim("other", "missing", is_null(ucol("a")));
    law.prerequisite = Some(Prerequisite { reason: "test".into(), probes: invalid.probes });
    let result = verify(&scan("t"), &spec(vec![], vec![law.clone()]));
    assert!(matches!(result, Err(SolverError::Ir(IrError::UnknownTable(_)))));
    let result = verify(&scan("t"), &spec(vec![law.clone()], vec![]));
    assert!(matches!(result, Err(SolverError::Ir(IrError::ConditionalAxiom { .. }))));
    law.prerequisite = Some(Prerequisite { reason: "test".into(), probes: Vec::new() });
    let result = verify(&scan("t"), &spec(vec![], vec![law]));
    assert!(matches!(result, Err(SolverError::Ir(IrError::ClaimWithoutProbes { .. }))));
}
