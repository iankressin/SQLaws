use std::error::Error as _;

use crate::test_support::*;
use crate::{SolverError, dump_smt2, verify, verify_with_parameters};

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

fn declaration(position: usize, ty: SqlType, nullable: bool) -> Parameter {
    Parameter { position: std::num::NonZeroUsize::new(position).unwrap(), ty, nullable }
}

fn parameter(position: usize, ty: SqlType, nullable: bool) -> ScalarExpression {
    ScalarExpression::Parameter(declaration(position, ty, nullable))
}

fn requiring(law: Claim, check: Claim) -> Claim {
    let prerequisite = Prerequisite { reason: check.label.text, probes: check.probes };
    Claim { prerequisite: Some(prerequisite), ..law }
}

#[test]
fn statement_parameters_are_shared_with_probes_and_independent_positions_can_differ() {
    let first = parameter(1, SqlType::Int, true);
    let second = parameter(2, SqlType::Int, true);
    let output = project(scan("t"), vec![(first.clone(), "x"), (second.clone(), "y")]);
    let laws = vec![
        claim("same", "t", neq(first.clone(), first.clone())),
        claim("independent", "t", and(eq(first, int_lit(7)), eq(second, int_lit(42)))),
    ];
    let results = verify(&output, &spec(vec![], laws)).unwrap();
    let [same, different] = results.as_slice() else { panic!("expected two judgments") };
    assert!(matches!(same.outcome, Outcome::Proven { .. }));
    let Outcome::Violated { counterexample, .. } = &different.outcome else {
        panic!("independent values should witness the violation");
    };
    let values = vec![CellValue::Int(7), CellValue::Int(42)];
    assert_eq!(counterexample.parameters.values().cloned().collect::<Vec<_>>(), values);
    assert_eq!(counterexample.output.rows, [Row { cells: values }]);
}

#[test]
fn nullability_and_text_identity_survive_counterexample_extraction() {
    let text = parameter(1, SqlType::Text, true);
    let flag = parameter(2, SqlType::Bool, false);
    let output = project(scan("t"), vec![(text.clone(), "word"), (flag.clone(), "flag")]);
    let laws = vec![
        claim("never", "t", is_null(flag)),
        claim("nullable", "t", is_null(text.clone())),
        claim("fixed by predicate", "t", eq(text, text_lit("orange"))),
    ];
    let results = verify(&output, &spec(vec![], laws)).unwrap();
    let [never, missing, named] = results.as_slice() else { panic!("expected three judgments") };
    assert!(matches!(never.outcome, Outcome::Proven { .. }));
    for (result, expected) in [(missing, CellValue::Null), (named, text_cell("orange"))] {
        let Outcome::Violated { counterexample, .. } = &result.outcome else {
            panic!("expected a witness");
        };
        assert_eq!(counterexample.parameters.values().next(), Some(&expected));
        assert_eq!(counterexample.output.rows.first().unwrap().cells.first(), Some(&expected));
    }
}

#[test]
fn incompatible_parameter_declarations_in_different_probes_are_rejected() {
    let input = project(scan("t"), vec![(parameter(1, SqlType::Int, true), "id")]);
    for invalid in [parameter(1, SqlType::Bool, true), parameter(1, SqlType::Int, false)] {
        let law = claim("conflict", "t", is_null(invalid));
        let err = verify(&input, &spec(vec![], vec![law])).unwrap_err();
        assert!(matches!(err, SolverError::Ir(IrError::ConflictingParameter(_))));
    }
}

#[test]
fn a_prerequisite_must_declare_parameters_like_the_rest_of_the_claim() {
    let number = || parameter(1, SqlType::Int, true);
    let uses_number = project(scan("t"), vec![(number(), "id")]);
    let conflict = IrError::ConflictingParameter(std::num::NonZeroUsize::MIN);
    for (plan, checked, inputs) in [
        (uses_number, ucol("a"), vec![]),
        (scan("t"), number(), vec![]),
        (scan("t"), ucol("a"), vec![declaration(1, SqlType::Int, true)]),
    ] {
        let check = claim("check", "t", is_null(parameter(1, SqlType::Bool, true)));
        let law = requiring(claim("law", "t", is_null(checked)), check);
        let spec = spec(vec![], vec![law]);
        let result = verify_with_parameters(&plan, &spec, InputDomain::POSTGRES, &inputs);
        assert_eq!(result, Err(SolverError::Ir(conflict.clone())));
    }
}

#[test]
fn a_parameter_used_only_in_a_prerequisite_stays_inside_its_type_domain() {
    let date = || parameter(1, SqlType::Date, true);
    let text = || parameter(1, SqlType::Text, true);
    let before = |left, right| bin(BinaryOp::TextBefore, left, right);
    let between = and(before(text_lit("a"), text()), before(text(), text_lit("b")));
    for (predicate, possible) in [
        (gt(date(), date_lit(Date::INFINITY)), false),
        (eq(date(), date_lit(Date::INFINITY)), true),
        (before(text(), text_lit("")), false),
        (between, true),
    ] {
        let check = claim("check", "t", predicate);
        let law = requiring(claim("law", "t", is_null(ucol("a"))), check);
        let result = verify(&scan("t"), &spec(vec![], vec![law]));
        let results = result.unwrap();
        if possible {
            let outcomes: Vec<_> = results.into_iter().map(|result| result.outcome).collect();
            assert_eq!(outcomes, [Outcome::Inconclusive { reason: "check".to_owned() }]);
            continue;
        }
        let [ClaimResult { outcome: Outcome::Violated { counterexample, .. }, .. }] =
            results.as_slice()
        else {
            panic!("expected one violation: {results:?}");
        };
        assert_eq!(counterexample.parameters.len(), 1);
    }
}

#[test]
fn an_inconclusive_law_keeps_the_verdicts_of_the_laws_around_it() {
    let missing = || is_null(ucol("a"));
    let broken = claim("broken", "t", missing());
    let kept = claim("kept", "t", and(missing(), is_not_null(ucol("a"))));
    let tie = claim("a tie", "t", is_not_null(ucol("a")));
    let undecided = requiring(claim("undecided", "t", missing()), tie);
    let laws = [broken, undecided, kept];
    for order in [[0, 1, 2], [1, 0, 2], [2, 1, 0], [1, 2, 0]] {
        let checked = order.map(|index| laws[index].clone()).to_vec();
        let results = verify(&scan("t"), &spec(vec![], checked)).unwrap();
        assert_eq!(results.len(), order.len());
        for (result, index) in results.iter().zip(order) {
            assert_eq!(result.label, laws[index].label);
            let expected = match &result.outcome {
                Outcome::Violated { counterexample, .. } => {
                    assert_eq!(counterexample.output.rows, [Row { cells: vec![CellValue::Null] }]);
                    0
                }
                Outcome::Inconclusive { reason } => {
                    assert_eq!(reason, "a tie");
                    1
                }
                Outcome::Proven { bound: proven, .. } => {
                    assert_eq!(*proven, bound(2));
                    2
                }
            };
            assert_eq!(expected, index, "{order:?}: {result:?}");
        }
    }
}

#[test]
fn a_law_z3_cannot_decide_does_not_end_the_check() {
    let square = eq(mul(ucol("a"), ucol("a")), numeric_lit("2.25"));
    let laws = vec![claim("no integer", "t", square), claim("broken", "t", is_null(ucol("a")))];
    let results = verify(&scan("t"), &spec(vec![], laws)).unwrap();
    let [undecided, broken] = results.as_slice() else { panic!("expected two judgments") };
    assert!(!matches!(undecided.outcome, Outcome::Violated { .. }), "{undecided:?}");
    assert!(matches!(broken.outcome, Outcome::Violated { .. }), "{broken:?}");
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
        Outcome::Proven { .. } | Outcome::Inconclusive { .. } => None,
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
