use std::cmp::Ordering;

use sqlws_ir::{
    BinaryOp, CellValue, ColumnName, ColumnRef, Literal, Numeric, Row, ScalarExpression, SqlType,
    TextPattern, UnaryOp,
};

use crate::shared::world::{Total, WorldError};

// SQL WHERE keeps a row only when its condition is TRUE; FALSE and UNKNOWN (NULL) drop it.
pub(crate) fn passes(
    condition: &ScalarExpression,
    columns: &[ColumnName],
    row: &Row,
) -> Result<bool, WorldError> {
    let value = RowScope { columns, row }.evaluate(condition)?;
    Ok(truth(value)? == Some(true))
}

#[derive(Clone, Copy)]
struct RowScope<'a> {
    columns: &'a [ColumnName],
    row: &'a Row,
}

impl RowScope<'_> {
    fn evaluate(self, expression: &ScalarExpression) -> Result<CellValue, WorldError> {
        match expression {
            ScalarExpression::Column(column) => self.cell(column),
            ScalarExpression::Literal(literal) => Ok(literal_cell(literal)),
            ScalarExpression::Unary { op, expr } => unary(*op, self.evaluate(expr)?),
            ScalarExpression::Binary { op, left, right } => {
                binary(*op, self.evaluate(left)?, self.evaluate(right)?)
            }
        }
    }

    fn cell(self, column: &ColumnRef) -> Result<CellValue, WorldError> {
        self.columns
            .iter()
            .position(|name| *name == column.column)
            .and_then(|index| self.row.cells.get(index))
            .cloned()
            .ok_or_else(|| WorldError::MissingColumn(column.column.clone()))
    }
}

fn literal_cell(literal: &Literal) -> CellValue {
    match literal {
        Literal::Null | Literal::TypedNull(_) => CellValue::Null,
        Literal::Int(value) => CellValue::Int(i128::from(*value)),
        Literal::Bool(value) => CellValue::Bool(*value),
        Literal::Text(text) => CellValue::Text(text.clone()),
        Literal::Date(date) => CellValue::Date(*date),
        Literal::Timestamp(at) => CellValue::Timestamp(*at),
        Literal::TimestampTz(at) => CellValue::TimestampTz(*at),
        Literal::Numeric(number) => CellValue::Numeric(number.clone()),
    }
}

fn unary(op: UnaryOp, value: CellValue) -> Result<CellValue, WorldError> {
    match op {
        // SQL IS NULL and IS NOT NULL are TRUE or FALSE, never NULL.
        UnaryOp::IsNull => Ok(CellValue::Bool(value.is_null())),
        UnaryOp::IsNotNull => Ok(CellValue::Bool(!value.is_null())),
        // SQL three-valued logic: NOT NULL is NULL.
        UnaryOp::Not => Ok(truth_cell(truth(value)?.map(|known| !known))),
        UnaryOp::Neg => negate(value),
    }
}

fn binary(op: BinaryOp, left: CellValue, right: CellValue) -> Result<CellValue, WorldError> {
    match op {
        BinaryOp::And => Ok(truth_cell(kleene_and(truth(left)?, truth(right)?))),
        BinaryOp::Or => Ok(truth_cell(kleene_or(truth(left)?, truth(right)?))),
        BinaryOp::Eq => Ok(truth_cell(equals(&left, &right)?)),
        BinaryOp::Neq => Ok(truth_cell(equals(&left, &right)?.map(|equal| !equal))),
        BinaryOp::Lt => Ok(truth_cell(order(&left, &right)?.map(Ordering::is_lt))),
        BinaryOp::Lte => Ok(truth_cell(order(&left, &right)?.map(Ordering::is_le))),
        BinaryOp::Gt => Ok(truth_cell(order(&left, &right)?.map(Ordering::is_gt))),
        BinaryOp::Gte => Ok(truth_cell(order(&left, &right)?.map(Ordering::is_ge))),
        BinaryOp::TextBefore => text_before(&left, &right),
        BinaryOp::Like | BinaryOp::ILike => match_pattern(op, &left, &right),
        BinaryOp::Add => arithmetic(Arithmetic::Add, &left, &right),
        BinaryOp::Sub => arithmetic(Arithmetic::Sub, &left, &right),
    }
}

fn match_pattern(
    op: BinaryOp,
    left: &CellValue,
    right: &CellValue,
) -> Result<CellValue, WorldError> {
    if left.is_null() || right.is_null() {
        return Ok(CellValue::Null);
    }
    let (CellValue::Text(value), CellValue::Text(source)) = (left, right) else {
        return Err(not_comparable(left, right));
    };
    let pattern = op
        .pattern_case()
        .and_then(|case| TextPattern::parse(case, source))
        .ok_or_else(|| not_comparable(left, right))?;
    Ok(CellValue::Bool(pattern.matches(value)))
}

fn text_before(left: &CellValue, right: &CellValue) -> Result<CellValue, WorldError> {
    if left.is_null() || right.is_null() {
        return Ok(CellValue::Null);
    }
    let (CellValue::Text(a), CellValue::Text(b)) = (left, right) else {
        return Err(not_comparable(left, right));
    };
    Ok(CellValue::Bool(a < b))
}

fn truth(value: CellValue) -> Result<Option<bool>, WorldError> {
    match value {
        CellValue::Null => Ok(None),
        CellValue::Bool(known) => Ok(Some(known)),
        CellValue::Int(_)
        | CellValue::Text(_)
        | CellValue::Date(_)
        | CellValue::Timestamp(_)
        | CellValue::TimestampTz(_)
        | CellValue::Numeric(_)
        | CellValue::Opaque(_) => Err(WorldError::NotBoolean { value }),
    }
}

fn truth_cell(truth: Option<bool>) -> CellValue {
    truth.map_or(CellValue::Null, CellValue::Bool)
}

// SQL three-valued AND: FALSE wins over NULL, so NULL AND FALSE is FALSE and NULL AND TRUE is NULL.
fn kleene_and(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    if left == Some(false) || right == Some(false) {
        return Some(false);
    }
    Some(left? && right?)
}

// SQL three-valued OR: TRUE wins over NULL, so NULL OR TRUE is TRUE and NULL OR FALSE is NULL.
fn kleene_or(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    if left == Some(true) || right == Some(true) {
        return Some(true);
    }
    Some(left? || right?)
}

// SQL = and <> are NULL when an operand is NULL; numeric equality holds across int and numeric.
fn equals(left: &CellValue, right: &CellValue) -> Result<Option<bool>, WorldError> {
    if left.is_null() || right.is_null() {
        return Ok(None);
    }
    if let Some((left_number, right_number)) = numeric_operands(left, right)? {
        return Ok(Some(numeric_order(&left_number, &right_number)?.is_eq()));
    }
    if left.sql_type() != right.sql_type() {
        return Err(not_comparable(left, right));
    }
    Ok(Some(left == right))
}

// SQL `<` evaluates to UNKNOWN (NULL) when either bound is NULL, so a NULL bound is never `<`.
pub(crate) fn strictly_less(left: &CellValue, right: &CellValue) -> Result<bool, WorldError> {
    Ok(order(left, right)? == Some(Ordering::Less))
}

// SQL <, <=, > and >= are NULL when an operand is NULL.
fn order(left: &CellValue, right: &CellValue) -> Result<Option<Ordering>, WorldError> {
    if left.is_null() || right.is_null() {
        return Ok(None);
    }
    if let Some((left_number, right_number)) = numeric_operands(left, right)? {
        return numeric_order(&left_number, &right_number).map(Some);
    }
    if left.sql_type() != right.sql_type() {
        return Err(not_comparable(left, right));
    }
    let (Some(left_key), Some(right_key)) = (order_key(left), order_key(right)) else {
        return Err(not_comparable(left, right));
    };
    Ok(Some(left_key.cmp(&right_key)))
}

fn order_key(value: &CellValue) -> Option<i128> {
    match value {
        CellValue::Int(units) => Some(*units),
        CellValue::Date(date) => Some(i128::from(date.days())),
        CellValue::Timestamp(at) | CellValue::TimestampTz(at) => Some(i128::from(at.micros())),
        CellValue::Null
        | CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Numeric(_)
        | CellValue::Opaque(_) => None,
    }
}

fn numeric_operands(
    left: &CellValue,
    right: &CellValue,
) -> Result<Option<(Numeric, Numeric)>, WorldError> {
    if !is_numeric(left) && !is_numeric(right) {
        return Ok(None);
    }
    let (Some(left_number), Some(right_number)) = (promoted(left), promoted(right)) else {
        return Err(not_comparable(left, right));
    };
    Ok(Some((left_number, right_number)))
}

// PostgreSQL orders numerics as -Infinity < finite values < Infinity < NaN, and NaN equals NaN.
fn numeric_order(left: &Numeric, right: &Numeric) -> Result<Ordering, WorldError> {
    let (Numeric::Finite(left_decimal), Numeric::Finite(right_decimal)) = (left, right) else {
        return Ok(left.cmp(right));
    };
    Total::of_decimal(left_decimal)?.compare(Total::of_decimal(right_decimal)?)
}

fn is_numeric(value: &CellValue) -> bool {
    value.sql_type() == Some(SqlType::Numeric)
}

// PostgreSQL casts an int operand to numeric exactly when the other operand is numeric.
fn promoted(value: &CellValue) -> Option<Numeric> {
    match value {
        CellValue::Int(units) => Some(Numeric::from_i128(*units)),
        CellValue::Numeric(number) => Some(number.clone()),
        CellValue::Null
        | CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Date(_)
        | CellValue::Timestamp(_)
        | CellValue::TimestampTz(_)
        | CellValue::Opaque(_) => None,
    }
}

fn not_comparable(left: &CellValue, right: &CellValue) -> WorldError {
    WorldError::NotComparable { left: left.clone(), right: right.clone() }
}

fn negate(value: CellValue) -> Result<CellValue, WorldError> {
    match value {
        // SQL arithmetic on NULL is NULL.
        CellValue::Null => Ok(CellValue::Null),
        CellValue::Int(units) => {
            units.checked_neg().map(CellValue::Int).ok_or(WorldError::Overflow)
        }
        CellValue::Numeric(number) => Ok(CellValue::Numeric(number.negate())),
        CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Date(_)
        | CellValue::Timestamp(_)
        | CellValue::TimestampTz(_)
        | CellValue::Opaque(_) => Err(WorldError::NotArithmetic { value }),
    }
}

#[derive(Clone, Copy)]
enum Arithmetic {
    Add,
    Sub,
}

impl Arithmetic {
    fn ints(self, left: i128, right: i128) -> Option<i128> {
        match self {
            Self::Add => left.checked_add(right),
            Self::Sub => left.checked_sub(right),
        }
    }

    fn numerics(self, left: &Numeric, right: &Numeric) -> Result<Numeric, WorldError> {
        match self {
            Self::Add => numeric_sum(left, right),
            // PostgreSQL numeric a - b equals a + (-b), so Infinity - Infinity is NaN.
            Self::Sub => numeric_sum(left, &right.negate()),
        }
    }
}

// SQL arithmetic is NULL when an operand is NULL; int with numeric computes in numeric.
fn arithmetic(
    op: Arithmetic,
    left: &CellValue,
    right: &CellValue,
) -> Result<CellValue, WorldError> {
    if left.is_null() || right.is_null() {
        return Ok(CellValue::Null);
    }
    if let (CellValue::Int(left_units), CellValue::Int(right_units)) = (left, right) {
        return op.ints(*left_units, *right_units).map(CellValue::Int).ok_or(WorldError::Overflow);
    }
    let (Some(left_number), Some(right_number)) = (promoted(left), promoted(right)) else {
        let value = if promoted(left).is_some() { right } else { left };
        return Err(WorldError::NotArithmetic { value: value.clone() });
    };
    op.numerics(&left_number, &right_number).map(CellValue::Numeric)
}

// PostgreSQL numeric addition is NaN when an operand is NaN or the operands are opposite
// infinities, an infinity when an operand is one, and the exact sum otherwise.
fn numeric_sum(left: &Numeric, right: &Numeric) -> Result<Numeric, WorldError> {
    match (left, right) {
        (Numeric::Finite(left_decimal), Numeric::Finite(right_decimal)) => {
            let sum = Total::of_decimal(left_decimal)?.plus(Total::of_decimal(right_decimal)?)?;
            Ok(Numeric::Finite(sum.to_decimal()?))
        }
        (
            Numeric::NaN,
            Numeric::NegInfinity | Numeric::Finite(_) | Numeric::Infinity | Numeric::NaN,
        )
        | (Numeric::NegInfinity | Numeric::Finite(_) | Numeric::Infinity, Numeric::NaN)
        | (Numeric::NegInfinity, Numeric::Infinity)
        | (Numeric::Infinity, Numeric::NegInfinity) => Ok(Numeric::NaN),
        (Numeric::Infinity, Numeric::Finite(_) | Numeric::Infinity)
        | (Numeric::Finite(_), Numeric::Infinity) => Ok(Numeric::Infinity),
        (Numeric::NegInfinity, Numeric::Finite(_) | Numeric::NegInfinity)
        | (Numeric::Finite(_), Numeric::NegInfinity) => Ok(Numeric::NegInfinity),
    }
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{
        BinaryOp, CellValue, CivilDate, ColumnName, ColumnRef, Date, Literal, Numeric, Row,
        ScalarExpression, TableName, Timestamp, UnaryOp,
    };

    use super::{passes, strictly_less};
    use crate::shared::world::WorldError;

    fn column(name: &str) -> ScalarExpression {
        ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new(name)))
    }

    fn literal(value: Literal) -> ScalarExpression {
        ScalarExpression::Literal(value)
    }

    fn null() -> ScalarExpression {
        literal(Literal::Null)
    }

    fn int(value: i64) -> ScalarExpression {
        literal(Literal::Int(value))
    }

    fn boolean(value: bool) -> ScalarExpression {
        literal(Literal::Bool(value))
    }

    fn text(value: &str) -> ScalarExpression {
        literal(Literal::Text(value.to_owned()))
    }

    fn numeric(text: &str) -> Numeric {
        Numeric::parse_output(text).unwrap()
    }

    fn number(text: &str) -> ScalarExpression {
        literal(Literal::Numeric(numeric(text)))
    }

    fn date(day: u8) -> ScalarExpression {
        literal(Literal::Date(Date::from_civil(CivilDate::new(2024, 1, day)).unwrap()))
    }

    fn unary(op: UnaryOp, expr: ScalarExpression) -> ScalarExpression {
        ScalarExpression::Unary { op, expr: Box::new(expr) }
    }

    fn binary(op: BinaryOp, left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
        ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
    }

    fn passes_on(
        condition: &ScalarExpression,
        cells: &[(&str, CellValue)],
    ) -> Result<bool, WorldError> {
        let columns: Vec<ColumnName> =
            cells.iter().map(|(name, _)| ColumnName::new(*name)).collect();
        let row = Row { cells: cells.iter().map(|(_, cell)| cell.clone()).collect() };
        passes(condition, &columns, &row)
    }

    fn passes_alone(condition: &ScalarExpression) -> Result<bool, WorldError> {
        passes_on(condition, &[])
    }

    #[test]
    fn kleene_logic() {
        let not = |expr| unary(UnaryOp::Not, expr);
        let and = |left, right| binary(BinaryOp::And, left, right);
        let or = |left, right| binary(BinaryOp::Or, left, right);
        assert_eq!(passes_alone(&not(and(null(), boolean(false)))), Ok(true));
        assert_eq!(passes_alone(&not(and(null(), boolean(true)))), Ok(false));
        assert_eq!(passes_alone(&or(null(), boolean(true))), Ok(true));
        assert_eq!(passes_alone(&not(or(null(), boolean(false)))), Ok(false));
        assert_eq!(passes_alone(&and(boolean(false), null())), Ok(false));
        assert_eq!(passes_alone(&or(boolean(true), null())), Ok(true));
        assert_eq!(passes_alone(&not(null())), Ok(false));
        let flag = [("f", CellValue::Null)];
        assert_eq!(passes_on(&not(and(column("f"), boolean(false))), &flag), Ok(true));
        assert_eq!(passes_on(&or(column("f"), boolean(false)), &flag), Ok(false));
    }

    #[test]
    fn null_comparisons_are_unknown() {
        let row = [("a", CellValue::Null)];
        let a_is_one = binary(BinaryOp::Eq, column("a"), int(1));
        assert_eq!(passes_on(&a_is_one, &row), Ok(false));
        assert_eq!(passes_on(&unary(UnaryOp::Not, a_is_one), &row), Ok(false));
        assert_eq!(passes_on(&unary(UnaryOp::IsNull, column("a")), &row), Ok(true));
        assert_eq!(passes_on(&unary(UnaryOp::IsNotNull, column("a")), &row), Ok(false));
        let a_plus_one = binary(BinaryOp::Add, column("a"), int(1));
        assert_eq!(passes_on(&unary(UnaryOp::IsNull, a_plus_one), &row), Ok(true));
        let not_a_below_one = unary(UnaryOp::Not, binary(BinaryOp::Lt, column("a"), int(1)));
        assert_eq!(passes_on(&not_a_below_one, &row), Ok(false));
        let a_differs = binary(BinaryOp::Neq, column("a"), int(1));
        assert_eq!(passes_on(&unary(UnaryOp::Not, a_differs), &row), Ok(false));
        let minus_a = unary(UnaryOp::Neg, column("a"));
        assert_eq!(passes_on(&unary(UnaryOp::IsNull, minus_a), &row), Ok(true));
        let both_null = binary(BinaryOp::Eq, null(), column("a"));
        assert_eq!(passes_on(&unary(UnaryOp::IsNull, both_null), &row), Ok(true));
    }

    #[test]
    fn numbers_promote_and_order_like_postgres() {
        let cases = [
            (BinaryOp::Eq, int(2), number("2.0")),
            (BinaryOp::Lt, number("-Infinity"), int(-5)),
            (BinaryOp::Lt, number("Infinity"), number("NaN")),
            (BinaryOp::Eq, number("NaN"), number("NaN")),
            (BinaryOp::Gt, number("NaN"), number("Infinity")),
            (BinaryOp::Lt, int(1), number("1.5")),
            (BinaryOp::Gte, number("Infinity"), number("Infinity")),
            (BinaryOp::Lte, number("0.10"), number("0.1")),
            (BinaryOp::Neq, number("NaN"), number("Infinity")),
        ];
        for (op, left, right) in cases {
            let condition = binary(op, left, right);
            assert_eq!(passes_alone(&condition), Ok(true), "{condition:?}");
        }
        assert_eq!(passes_alone(&binary(BinaryOp::Eq, number("NaN"), int(0))), Ok(false));
    }

    #[test]
    fn numeric_arithmetic_keeps_specials() {
        let minus_infinity = unary(UnaryOp::Neg, number("Infinity"));
        let cases = [
            (binary(BinaryOp::Add, number("Infinity"), minus_infinity), number("NaN")),
            (binary(BinaryOp::Sub, number("Infinity"), int(1)), number("Infinity")),
            (binary(BinaryOp::Add, number("1.5"), int(1)), number("2.5")),
            (binary(BinaryOp::Sub, number("Infinity"), number("Infinity")), number("NaN")),
            (binary(BinaryOp::Sub, int(1), number("-Infinity")), number("Infinity")),
            (binary(BinaryOp::Add, number("NaN"), number("-Infinity")), number("NaN")),
            (binary(BinaryOp::Sub, number("0.3"), number("0.75")), number("-0.45")),
        ];
        for (expression, expected) in cases {
            let condition = binary(BinaryOp::Eq, expression, expected);
            assert_eq!(passes_alone(&condition), Ok(true), "{condition:?}");
        }
        let minus_a = binary(BinaryOp::Eq, unary(UnaryOp::Neg, column("a")), int(-3));
        assert_eq!(passes_on(&minus_a, &[("a", CellValue::Int(3))]), Ok(true));
    }

    #[test]
    fn int_arithmetic_reports_overflow() {
        let largest = [("a", CellValue::Int(i128::MAX))];
        let a_plus_one = binary(BinaryOp::Eq, binary(BinaryOp::Add, column("a"), int(1)), int(0));
        assert_eq!(passes_on(&a_plus_one, &largest), Err(WorldError::Overflow));
        let smallest = [("a", CellValue::Int(i128::MIN))];
        let minus_a = binary(BinaryOp::Eq, unary(UnaryOp::Neg, column("a")), int(0));
        assert_eq!(passes_on(&minus_a, &smallest), Err(WorldError::Overflow));
        let a_minus_one = binary(BinaryOp::Lt, binary(BinaryOp::Sub, column("a"), int(1)), int(0));
        assert_eq!(passes_on(&a_minus_one, &smallest), Err(WorldError::Overflow));
    }

    #[test]
    fn temporal_values_compare_within_their_type() {
        assert_eq!(passes_alone(&binary(BinaryOp::Lt, date(1), date(2))), Ok(true));
        assert_eq!(passes_alone(&binary(BinaryOp::Gte, date(1), date(2))), Ok(false));
        let at = Timestamp::from_micros(0).unwrap();
        let mixed = binary(
            BinaryOp::Lt,
            literal(Literal::Timestamp(at)),
            literal(Literal::TimestampTz(at)),
        );
        assert_eq!(
            passes_alone(&mixed),
            Err(WorldError::NotComparable {
                left: CellValue::Timestamp(at),
                right: CellValue::TimestampTz(at),
            })
        );
        let later = Timestamp::from_micros(1).unwrap();
        let ordered = binary(
            BinaryOp::Lt,
            literal(Literal::TimestampTz(at)),
            literal(Literal::TimestampTz(later)),
        );
        assert_eq!(passes_alone(&ordered), Ok(true));
    }

    #[test]
    fn text_bool_and_opaque_compare_for_equality_only() {
        assert_eq!(passes_alone(&binary(BinaryOp::Eq, text("a"), text("a"))), Ok(true));
        assert_eq!(
            passes_alone(&binary(BinaryOp::Lt, text("a"), text("b"))),
            Err(WorldError::NotComparable {
                left: CellValue::Text("a".to_owned()),
                right: CellValue::Text("b".to_owned()),
            })
        );
        assert_eq!(passes_alone(&binary(BinaryOp::Neq, boolean(true), boolean(false))), Ok(true));
        let opaque =
            [("v", CellValue::Opaque("v0".to_owned())), ("w", CellValue::Opaque("v0".to_owned()))];
        assert_eq!(passes_on(&binary(BinaryOp::Eq, column("v"), column("w")), &opaque), Ok(true));
        assert!(matches!(
            passes_on(&binary(BinaryOp::Gt, column("v"), column("w")), &opaque),
            Err(WorldError::NotComparable { .. })
        ));
    }

    #[test]
    fn mixed_types_do_not_compare() {
        assert_eq!(
            passes_alone(&binary(BinaryOp::Eq, int(1), text("1"))),
            Err(WorldError::NotComparable {
                left: CellValue::Int(1),
                right: CellValue::Text("1".to_owned()),
            })
        );
        assert_eq!(
            passes_alone(&binary(BinaryOp::Lt, number("1.5"), boolean(true))),
            Err(WorldError::NotComparable {
                left: CellValue::Numeric(numeric("1.5")),
                right: CellValue::Bool(true),
            })
        );
    }

    #[test]
    fn arithmetic_and_logic_reject_wrong_operands() {
        let text_plus_one = binary(BinaryOp::Eq, binary(BinaryOp::Add, text("a"), int(1)), int(1));
        assert_eq!(
            passes_alone(&text_plus_one),
            Err(WorldError::NotArithmetic { value: CellValue::Text("a".to_owned()) })
        );
        let one_minus_true =
            binary(BinaryOp::Eq, binary(BinaryOp::Sub, number("1"), boolean(true)), int(1));
        assert_eq!(
            passes_alone(&one_minus_true),
            Err(WorldError::NotArithmetic { value: CellValue::Bool(true) })
        );
        assert_eq!(
            passes_alone(&unary(UnaryOp::Not, int(1))),
            Err(WorldError::NotBoolean { value: CellValue::Int(1) })
        );
        assert_eq!(
            passes_alone(&binary(BinaryOp::Add, int(1), int(1))),
            Err(WorldError::NotBoolean { value: CellValue::Int(2) })
        );
        assert_eq!(
            passes_alone(&binary(BinaryOp::Or, boolean(true), number("2.5"))),
            Err(WorldError::NotBoolean { value: CellValue::Numeric(numeric("2.5")) })
        );
    }

    #[test]
    fn missing_column_is_an_error() {
        let condition = binary(BinaryOp::Eq, column("zz"), int(1));
        assert_eq!(
            passes_on(&condition, &[("a", CellValue::Int(1))]),
            Err(WorldError::MissingColumn(ColumnName::new("zz")))
        );
    }

    #[test]
    fn a_qualified_column_reads_the_cell_of_its_name() {
        let qualified = ColumnRef::qualified(TableName::public("t"), ColumnName::new("a"));
        let condition = binary(BinaryOp::Eq, ScalarExpression::Column(qualified), int(1));
        assert_eq!(
            passes_on(&condition, &[("b", CellValue::Int(2)), ("a", CellValue::Int(1))]),
            Ok(true)
        );
    }

    #[test]
    fn strictly_less_handles_nulls_and_all_orderable_types() {
        let cell = |text: &str| CellValue::Numeric(numeric(text));
        let day =
            |day: u8| CellValue::Date(Date::from_civil(CivilDate::new(2026, 11, day)).unwrap());
        let (at, later) = (Timestamp::from_micros(0).unwrap(), Timestamp::from_micros(1).unwrap());
        let (null, two) = (CellValue::Null, CellValue::Int(2));
        let cases = [
            (null.clone(), two.clone(), false),
            (two.clone(), null.clone(), false),
            (null.clone(), null.clone(), false),
            (two.clone(), two.clone(), false),
            (CellValue::Int(3), two.clone(), false),
            (CellValue::Int(1), two.clone(), true),
            (two.clone(), cell("2.5"), true),
            (two.clone(), cell("2.0"), false),
            (cell("1.5"), two, true),
            (CellValue::Int(10), cell("NaN"), true),
            (cell("NaN"), cell("NaN"), false),
            (cell("-Infinity"), cell("Infinity"), true),
            (day(1), day(5), true),
            (day(5), day(5), false),
            (CellValue::Timestamp(at), CellValue::Timestamp(later), true),
            (CellValue::Timestamp(later), CellValue::Timestamp(at), false),
            (CellValue::TimestampTz(Timestamp::NEG_INFINITY), CellValue::TimestampTz(at), true),
            (null, CellValue::Text("a".to_owned()), false),
        ];
        for (left, right, expected) in cases {
            assert_eq!(strictly_less(&left, &right), Ok(expected), "{left:?} < {right:?}");
        }
        let (a, b) = (CellValue::Text("a".to_owned()), CellValue::Text("b".to_owned()));
        assert_eq!(
            strictly_less(&a, &b),
            Err(WorldError::NotComparable { left: a.clone(), right: b.clone() })
        );
    }

    #[test]
    fn text_order_replays_code_points_and_unknown_predicates() {
        for (a, b, expected) in [
            ("", "a", true),
            ("Z", "a", true),
            ("é", "😀", true),
            ("é", "z", false),
            ("aa", "a", false),
            ("a", "a", false),
        ] {
            assert_eq!(passes_alone(&binary(BinaryOp::TextBefore, text(a), text(b))), Ok(expected));
        }
        let cmp = binary(BinaryOp::TextBefore, null(), text("end"));
        assert_eq!(passes_alone(&cmp), Ok(false));
        assert_eq!(passes_alone(&unary(UnaryOp::Not, cmp)), Ok(false));
    }
}
