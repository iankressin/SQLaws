use sqlws_ir::BinaryOp::{Div, NullIf, Rem};
use sqlws_ir::Quotient::{Integer, Numeric as Rounded};

use crate::support::prelude::*;

use Verdict::{Fails, Holds};

const UNDECIDED: &str = "a violation needs a quotient that sqlws could not find, or inputs on \
                         which a division by zero stops the statement. Guard the divisor with \
                         NULLIF";
const EMPTY_INPUT: &str =
    "a division by zero stops the query on empty input. Guard the divisor with NULLIF";

/// A query over `t` and its divisions.
#[derive(Debug, Clone)]
struct Statement {
    plan: RelationalExpression,
    sites: Vec<ZeroDivisorSite>,
}

impl Statement {
    fn of(value: ScalarExpression) -> Self {
        Self { plan: project(scan("t", None), vec![(value, "q")]), sites: Vec::new() }
    }

    fn kept_where(self, condition: ScalarExpression) -> Self {
        let RelationalExpression::Project { input, items } = self.plan else {
            panic!("only a projection reads the filtered rows: {:?}", self.plan);
        };
        let input = Box::new(filter(*input, condition));
        Self { plan: RelationalExpression::Project { input, items }, ..self }
    }

    fn raising(self, numerator: ScalarExpression, denominator: ScalarExpression) -> Self {
        let site = ZeroDivisorSite {
            expression: "a / b".to_owned(),
            rows: project(scan("t", None), vec![(numerator, "n"), (denominator, "d")]),
            numerator: ColumnName::new("n"),
            denominator: ColumnName::new("d"),
            null_if: None,
        };
        Self { sites: vec![site], ..self }
    }
}

/// `left op right` over every row of `t`, which raises if a divisor is zero.
fn unguarded(op: BinaryOp, left: &str, right: &str) -> Statement {
    Statement::of(bin(op, ucol(left), ucol(right))).raising(ucol(left), ucol(right))
}

fn guarded(op: BinaryOp, left: &str, right: &str) -> Statement {
    Statement::of(bin(op, ucol(left), nonzero(right)))
}

fn nonzero(column: &str) -> ScalarExpression {
    bin(NullIf, ucol(column), int_lit(0))
}

#[derive(Debug)]
struct Statements<'a> {
    tables: CatalogHost<'a>,
    query: &'a Statement,
    reference: &'a Statement,
}

impl Host for Statements<'_> {
    fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError> {
        self.tables.relation(name)
    }

    fn query_output<'a>(
        &'a self,
        subject: &'a Relation<'_>,
    ) -> Result<&'a OutputSchema, HostError> {
        self.tables.query_output(subject)
    }

    fn zero_divisors(&self) -> Result<&[ZeroDivisorSite], HostError> {
        Ok(&self.query.sites)
    }

    fn reference(&self, _name: &str) -> Result<Relation<'_>, HostError> {
        Ok(Relation::from_plan(self.tables.catalog, self.reference.plan.clone())?)
    }

    fn reference_zero_divisors(&self, _name: &str) -> Result<&[ZeroDivisorSite], HostError> {
        Ok(&self.reference.sites)
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Verdict {
    Holds,
    Fails,
    Open(String),
}

fn open(reason: &str) -> Verdict {
    Verdict::Open(reason.to_owned())
}

fn verdict(catalog: &Catalog, law: &Call, query: &Statement, reference: &Statement) -> Verdict {
    let subject = Relation::from_plan(catalog, query.plan.clone()).unwrap();
    let host = Statements { tables: CatalogHost { catalog }, query, reference };
    let laws = bind(law, &Site { subject: &subject, host: &host, form: Form::Law }).unwrap();
    let spec =
        VerificationSpec { catalog: catalog.clone(), axioms: vec![], laws, max_bound: bound(2) };
    match verify(&query.plan, &spec) {
        Ok(results) => {
            let [result] = <[_; 1]>::try_from(results).unwrap();
            let Some((counterexample, _)) = violation_up_to(result.outcome, 2) else {
                return Holds;
            };
            assert_no_error(&counterexample, [query, reference]);
            Fails
        }
        Err(SolverError::Inconclusive { reason }) => Verdict::Open(reason),
        Err(error) => panic!("{law:?} on {query:?}: {error:?}"),
    }
}

fn same_as() -> Call {
    Call::new(LawName::new("same_as")).with("reference", Value::Reference("prior.sql".to_owned()))
}

/// A replay in `PostgreSQL` must return rows instead of an error.
fn assert_no_error(counterexample: &Counterexample, statements: [&Statement; 2]) {
    let input = input_table(counterexample, "t");
    let read = |item: &ProjectionItem| {
        let ScalarExpression::Column(column) = &item.expr else {
            panic!("{:?} is not a column of {counterexample:#?}", item.expr);
        };
        column_cells(input, column.column.as_str())
    };
    for site in statements.iter().flat_map(|statement| &statement.sites) {
        let RelationalExpression::Project { items, .. } = &site.rows else {
            panic!("{:?} must project the operands", site.rows);
        };
        let [dividends, divisors] = [0, 1].map(|operand| read(&items[operand]));
        for (dividend, divisor) in dividends.iter().zip(&divisors) {
            let zero = [CellValue::Int(0), numeric_cell("0")].contains(divisor);
            let raises = zero && !dividend.is_null() && *dividend != numeric_cell("NaN");
            assert!(!raises, "{counterexample:#?}");
        }
    }
}

fn assert_comparison(
    catalog: &Catalog,
    query: &Statement,
    reference: &Statement,
    expected: &Verdict,
) {
    let actual = verdict(catalog, &same_as(), query, reference);
    assert_eq!(&actual, expected, "{query:?}\n{reference:?}");
}

#[test]
fn integer_quotients_and_remainders_compare_by_value_and_a_lone_error_leaves_the_law_open() {
    let catalog = tables(&[("t", "a int, b int")]);
    let (quotient, remainder) = (Div(Integer), Rem);
    let by = |op, divisor| Statement::of(bin(op, ucol("a"), int_lit(divisor)));
    let negated = |op| {
        let dividend = unary(UnaryOp::Neg, ucol("a"));
        Statement::of(unary(UnaryOp::Neg, bin(op, dividend, int_lit(2))))
    };
    let rebuilt = {
        let shifted = bin(BinaryOp::Sub, ucol("a"), bin(remainder, ucol("a"), int_lit(3)));
        Statement::of(bin(quotient, shifted, int_lit(3)))
    };
    for (query, reference, expected) in [
        (unguarded(quotient, "a", "b"), unguarded(quotient, "a", "b"), Holds),
        (unguarded(quotient, "a", "b"), unguarded(quotient, "b", "a"), Fails),
        (unguarded(quotient, "a", "b"), guarded(quotient, "a", "b"), open(UNDECIDED)),
        (unguarded(remainder, "a", "b"), guarded(remainder, "a", "b"), open(UNDECIDED)),
        (unguarded(remainder, "a", "b"), unguarded(quotient, "a", "b"), Fails),
        (guarded(quotient, "a", "b"), guarded(quotient, "a", "b"), Holds),
        (guarded(remainder, "a", "b"), guarded(remainder, "b", "a"), Fails),
        (guarded(quotient, "a", "a"), guarded(quotient, "b", "b"), Fails),
        (by(quotient, 1), Statement::of(ucol("a")), Holds),
        (by(quotient, 2), by(quotient, -2), Fails),
        (by(remainder, 2), by(remainder, -2), Holds),
        (by(quotient, 2), negated(quotient), Holds),
        (by(remainder, 2), negated(remainder), Holds),
        (by(quotient, 3), rebuilt, Holds),
    ] {
        assert_comparison(&catalog, &query, &reference, &expected);
    }
}

#[test]
fn numeric_quotients_compare_after_rounding() {
    let catalog = tables(&[("t", "a numeric(6,2), b numeric(6,2)")]);
    let ratio = Div(Rounded { scale: 2 });
    let by = |divisor| Statement::of(bin(ratio, ucol("a"), numeric_lit(divisor)));
    let sum = |left, right| Statement::of(add(left, right));
    let third = || bin(ratio, ucol("a"), int_lit(3));
    for (query, reference, expected) in [
        (guarded(ratio, "a", "b"), guarded(ratio, "a", "b"), Holds),
        (guarded(ratio, "a", "b"), guarded(ratio, "b", "a"), Fails),
        (unguarded(ratio, "a", "b"), guarded(ratio, "a", "b"), Fails),
        (by("4"), Statement::of(bin(ratio, ucol("a"), numeric_lit("-4"))), Fails),
        (by("0.5"), sum(ucol("a"), ucol("a")), Holds),
        (sum(add(third(), third()), third()), Statement::of(ucol("a")), Fails),
    ] {
        assert_comparison(&catalog, &query, &reference, &expected);
    }
}

#[test]
fn a_condition_on_a_quotient_that_no_input_meets_is_open_unless_the_divisor_is_a_constant() {
    let catalog = tables(&[("t", "a int not null, b int not null")]);
    let small = lt(ucol("a"), int_lit(100));
    let large = gt(ucol("b"), int_lit(1000));
    let three = |divisor| eq(bin(Div(Integer), ucol("a"), divisor), int_lit(3));
    let rows = |condition| Statement::of(ucol("a")).kept_where(condition);
    let none = rows(bool_lit(false));
    let unsettled = rows(and(and(small.clone(), large.clone()), three(nonzero("b"))));
    assert_comparison(&catalog, &unsettled, &none, &open(UNDECIDED));
    let proven = rows(and(small, three(int_lit(1001))));
    assert_comparison(&catalog, &proven, &none, &Holds);
    let found = rows(and(large, three(nonzero("b"))));
    assert_comparison(&catalog, &found, &none, &Fails);
}

#[test]
fn an_error_on_empty_input_leaves_on_empty_open_and_other_laws_cover_finished_results() {
    let catalog = tables(&[("t", "a int not null, b int not null, c int")]);
    let on_empty = Call::new(LawName::new("on_empty")).with("expected", Value::Keyword("no_rows"));
    let quotient = |left, right| bin(Div(Integer), left, right);
    let constant = Statement::of(quotient(int_lit(1), int_lit(0)))
        .kept_where(bool_lit(false))
        .raising(int_lit(1), int_lit(0));
    let nullable = Statement::of(quotient(ucol("a"), ucol("c"))).raising(ucol("a"), ucol("c"));
    let plain = unguarded(Div(Integer), "a", "b");
    for (law, query, expected) in [
        (&on_empty, &constant, open(EMPTY_INPUT)),
        (&on_empty, &plain, Holds),
        (&not_null_law("q"), &plain, Holds),
        (&not_null_law("q"), &guarded(Div(Integer), "a", "b"), Fails),
        (&not_null_law("q"), &nullable, Fails),
        (&unique_law(&["q"], false), &plain, Fails),
    ] {
        assert_eq!(verdict(&catalog, law, query, query), expected, "{law:?} on {query:?}");
    }
}

/// The value the solver gives `operation` on the only row of `t`.
fn solved(data: &Db, operation: &ScalarExpression) -> CellValue {
    let plan = project(scan("t", None), vec![(operation.clone(), "q")]);
    let never = Call::new(LawName::new("on_empty")).with("expected", Value::Keyword("no_rows"));
    let present = Probe { rows: plan.clone(), says: Message(Vec::new()) };
    let (_, bound_law) =
        spec(data.catalog.clone(), Vec::new(), vec![never], 1).bind_one(&scan("t", None));
    let claim = Claim { probes: vec![present], ..bound_law };
    let pins = super::support::pin::pin_dataset(&data.catalog, &data.tables);
    let (counterexample, _) = violated(claim_outcome(&plan, &data.catalog, &pins, &claim, 1));
    cell(&counterexample.output, 0, "q").clone()
}

/// Whether the evaluator keeps the only row of `t` in `WHERE operation = value`.
fn evaluates_to(data: &Db, operation: &ScalarExpression, value: &CellValue) -> bool {
    let equal = if let CellValue::Numeric(value) = value {
        eq(operation.clone(), ScalarExpression::Literal(Literal::Numeric(value.clone())))
    } else if let CellValue::Int(value) = value {
        eq(operation.clone(), int_lit(i64::try_from(*value).expect("a small quotient")))
    } else {
        assert!(value.is_null(), "a quotient cannot be {value:?}");
        is_null(operation.clone())
    };
    let plan = filter(scan("t", None), equal);
    let law = Call::new(LawName::new("preserves_count"))
        .with("input_table", Value::table("t"))
        .with("input_schema", Value::Schema(SchemaName::public()))
        .with("filtered", Value::Flag(true));
    let spec = spec(data.catalog.clone(), Vec::new(), vec![law.clone()], 1);
    let output = &data.tables[&TableName::public("t")];
    spec.law_holds(&plan, &law, &data.tables, output).unwrap()
}

#[test]
fn the_solver_and_the_evaluator_agree_on_sampled_operands() {
    let whole = ["0", "1", "-1", "7", "-7", "2", "-2", "NULL"];
    let numbers =
        ["0.0", "0.01", "-0.07", "1.0", "-2.5", "7.0", "19.99", "-9999.99", "NaN", "Infinity"];
    let wide = ["1.0", "0.0001", "-10001.0", "99999999.9999", "3.0", "NULL", "-Infinity"];
    let ratio = |scale| Div(Rounded { scale });
    for (ty, dividends, divisors, operators) in [
        ("int", &whole[..], &whole[..], vec![Div(Integer), Rem]),
        ("numeric(6,2)", &numbers[..8], &numbers[..8], vec![ratio(2)]),
        ("numeric", &numbers[..], &wide[..], vec![ratio(4), ratio(20)]),
    ] {
        let pairs = dividends.iter().flat_map(|a| divisors.iter().map(move |b| (*a, *b)));
        for (dividend, divisor) in pairs {
            let row = format!("{dividend} {divisor}");
            let data = db(&[("t", &format!("a {ty}, b {ty}"), &row)]);
            for &op in &operators {
                assert_same_value(&data, op, &row);
            }
        }
    }
}

fn assert_same_value(data: &Db, op: BinaryOp, row: &str) {
    let operation = bin(op, ucol("a"), nonzero("b"));
    let value = solved(data, &operation);
    assert!(evaluates_to(data, &operation, &value), "{row} {op:?}: {value:?}");
    let other = if value.is_null() { CellValue::Int(0) } else { CellValue::Null };
    assert!(!evaluates_to(data, &operation, &other), "{row} {op:?}");
}
