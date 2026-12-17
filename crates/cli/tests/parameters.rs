#![cfg(test)]

use sqlws::laws::{CountOptions, not_null, preserves_count, unique};
use sqlws::sql::column;
use sqlws::{
    CellValue, CheckError, Param, ParameterKey, Query, RawSql, ReportOutcome, ReportViolation,
    Result, SqlRow, SqlType, Statement, Verifier, with_params,
};

const SCHEMA: &str = include_str!("fixtures/schemas/schema.toml");
const PAYMENTS: &str = "SELECT payment_id FROM payments WHERE payment_id = $1 AND order_id = $2";

#[derive(Clone, Copy)]
struct PaymentLookup;

impl Query for PaymentLookup {
    type Adapter = RawSql;
    type Row = SqlRow;

    fn render(self) -> Result<Statement, CheckError> {
        Ok(Statement::new(PAYMENTS).with_parameter_names(["payment", "order"]))
    }
}

enum PaymentParam {
    Order,
}

impl ParameterKey<PaymentLookup> for PaymentParam {
    fn name(&self) -> &str {
        match self {
            Self::Order => "order",
        }
    }
}

#[test]
fn fixed_named_and_positional_inputs_have_equal_reports_and_replay() {
    let verifier = Verifier::from_toml(SCHEMA).unwrap();
    let laws = [unique(column("payment_id"))];
    let named = with_params(PaymentLookup, [(PaymentParam::Order, Param::fixed(42))]);
    let positional = with_params(PaymentLookup, [Param::symbolic(), Param::fixed(42)]);
    let report = verifier.verify(named, &laws).unwrap();
    assert_eq!(report, verifier.verify(positional, &laws).unwrap());
    let [payment, order] = report.parameters.as_slice() else { panic!("expected two inputs") };
    assert_eq!(payment.fixed, None);
    assert!(payment.nullable);
    assert_eq!(order.name.as_deref(), Some("order"));
    assert_eq!(order.fixed, Some(CellValue::Int(42)));
    let ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. }) =
        &report.results[0].outcome
    else {
        panic!("duplicate payment ids are allowed");
    };
    let CellValue::Int(value) = counterexample.parameters[&payment.position] else {
        panic!("a null parameter would match no rows");
    };
    assert_eq!(counterexample.parameters[&order.position], CellValue::Int(42));
    let replay =
        with_params(PAYMENTS, [Param::fixed(i64::try_from(value).unwrap()), Param::fixed(42)]);
    assert!(!verifier.verify(replay, &laws).unwrap().passed());
    assert!(report.to_string().contains("$2 (order) = 42"));
    assert!(verifier.verify(PAYMENTS, &laws).unwrap().parameters.iter().all(|p| p.fixed.is_none()));
}

#[test]
fn an_unused_cte_still_has_a_replayable_parameter_assignment() {
    let sql = "WITH u AS (SELECT order_id FROM orders WHERE amount = $1)
               SELECT payment_id FROM payments";
    let verifier = Verifier::from_toml(SCHEMA).unwrap();
    let laws = [unique(column("payment_id"))];
    let report = verifier.verify(with_params(sql, [Param::symbolic().not_null()]), &laws).unwrap();
    let ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. }) =
        &report.results[0].outcome
    else {
        panic!("payment ids need not be unique");
    };
    let CellValue::Int(value) = counterexample.parameters[&report.parameters[0].position] else {
        panic!("the unused parameter must still be a valid non-null integer");
    };
    let replay = with_params(sql, [Param::fixed(i64::try_from(value).unwrap())]);
    assert!(!verifier.verify(replay, &laws).unwrap().passed());
}

#[test]
fn all_rows_share_one_value_even_in_a_copied_probe() {
    let verifier = Verifier::from_toml(SCHEMA).unwrap();
    let sql = "SELECT payment_id FROM payments WHERE order_id = $1";
    let filtered = [preserves_count("payments", CountOptions::default().filtered())];
    verifier.assert_sql(sql, &filtered).unwrap();
    let all = [preserves_count("payments", CountOptions::default())];
    assert!(!verifier.verify(sql, &all).unwrap().passed());
    let sql = "SELECT order_id FROM orders WHERE amount = $1 AND amount <> $1";
    verifier.assert_sql(sql, &[unique(column("order_id"))]).unwrap();
}

#[test]
fn null_and_independent_positions_follow_sql_three_valued_logic() {
    let verifier = Verifier::from_toml(SCHEMA).unwrap();
    let laws = [unique(column("payment_id"))];
    let repeated = "SELECT payment_id FROM payments WHERE order_id = $1 AND order_id <> $1";
    let distinct = "SELECT payment_id FROM payments WHERE order_id = $1 AND order_id <> $2";
    verifier.assert_sql(repeated, &laws).unwrap();
    assert!(!verifier.verify(distinct, &laws).unwrap().passed());
    verifier.assert_sql(with_params(distinct, [Param::null()]), &laws).unwrap();
    let project = "SELECT $1 AS id FROM payments";
    let laws = [not_null(column("id"))];
    let any = Param::symbolic().typed(SqlType::Int);
    let nullable = verifier.verify(with_params(project, [any.clone()]), &laws).unwrap();
    assert!(!nullable.passed());
    verifier.assert_sql(with_params(project, [any.not_null()]), &laws).unwrap();
}

#[test]
fn names_are_never_inferred_and_extra_positions_never_pass() {
    let verifier = Verifier::from_toml(SCHEMA).unwrap();
    let laws = [unique(column("payment_id"))];
    let missing = with_params(PAYMENTS, [("order", Param::fixed(42))]);
    assert!(matches!(verifier.verify(missing, &laws), Err(CheckError::UnknownName(_))));
    let extra = with_params(PAYMENTS, [Param::symbolic(), Param::fixed(1), Param::symbolic()]);
    assert!(verifier.verify(extra, &laws).is_err());
    let conflict =
        with_params(PaymentLookup, [("order", Param::fixed(1)), ("order", Param::fixed(2))]);
    assert!(matches!(verifier.verify(conflict, &laws), Err(CheckError::DuplicateName(_))));
    assert!(verifier.verify(with_params(PAYMENTS, [Param::null().not_null()]), &laws).is_err());
}
