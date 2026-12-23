use std::cmp::Ordering;

use sqlws_ir::{
    BinaryOp, CaseBranch, CellValue, ColumnName, ColumnRef, Numeric, ParameterValues, Row,
    ScalarExpression, SqlType, TextPattern, UnaryOp,
};

use crate::shared::world::{Total, WorldError};

// SQL: WHERE keeps a row only when its condition is TRUE; FALSE and UNKNOWN (NULL) drop it.
pub(crate) fn passes(
    condition: &ScalarExpression,
    columns: &[ColumnName],
    row: &Row,
    parameters: Option<&ParameterValues>,
) -> Result<bool, WorldError> {
    let value = evaluate(condition, columns, row, parameters)?;
    Ok(truth(value)? == Some(true))
}

pub(crate) fn evaluate(
    expression: &ScalarExpression,
    columns: &[ColumnName],
    row: &Row,
    parameters: Option<&ParameterValues>,
) -> Result<CellValue, WorldError> {
    RowScope { columns, row, parameters }.evaluate(expression)
}

#[derive(Clone, Copy)]
struct RowScope<'a> {
    columns: &'a [ColumnName],
    row: &'a Row,
    parameters: Option<&'a ParameterValues>,
}

impl RowScope<'_> {
    fn evaluate(self, expression: &ScalarExpression) -> Result<CellValue, WorldError> {
        match expression {
            ScalarExpression::Column(column) => self.cell(column),
            ScalarExpression::Parameter(parameter) => {
                let position = parameter.position;
                let value = self
                    .parameters
                    .and_then(|values| values.get(&position))
                    .ok_or(WorldError::MissingParameter(position))?;
                if !value.matches_type(parameter.ty) || (!parameter.nullable && value.is_null()) {
                    return Err(WorldError::InvalidParameter(position));
                }
                Ok(value.clone())
            }
            ScalarExpression::Literal(literal) => Ok(literal.into()),
            ScalarExpression::Unary { op, expr } => unary(op, self.evaluate(expr)?),
            ScalarExpression::Binary { op, left, right } => {
                binary(*op, self.evaluate(left)?, || self.evaluate(right))
            }
            ScalarExpression::Case { branches, otherwise } => self.case(branches, otherwise),
        }
    }

    // SQL: CASE evaluates its conditions in order, then only the value it returns.
    fn case(
        self,
        branches: &[CaseBranch],
        otherwise: &ScalarExpression,
    ) -> Result<CellValue, WorldError> {
        for CaseBranch { condition, value } in branches {
            if truth(self.evaluate(condition)?)? == Some(true) {
                return self.evaluate(value);
            }
        }
        self.evaluate(otherwise)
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

fn unary(op: &UnaryOp, value: CellValue) -> Result<CellValue, WorldError> {
    match op {
        // SQL: IS NULL and IS NOT NULL are TRUE or FALSE, never NULL.
        UnaryOp::IsNull => Ok(CellValue::Bool(value.is_null())),
        UnaryOp::IsNotNull => Ok(CellValue::Bool(!value.is_null())),
        // SQL: three-valued logic: NOT NULL is NULL.
        UnaryOp::Not => Ok(truth_cell(truth(value)?.map(|known| !known))),
        UnaryOp::Neg => negate(value),
        UnaryOp::CastToInt => cast(value, rounded_to_int),
        UnaryOp::CastToNumeric(typmod) => cast(value, |number| {
            let rounded = number.apply_typmod(*typmod).map(CellValue::Numeric);
            rounded.map_err(|_| WorldError::CastRaises { value: number.clone() })
        }),
        UnaryOp::Time(op) => op.apply(&value).ok_or(WorldError::Overflow),
    }
}

fn binary(
    op: BinaryOp,
    left: CellValue,
    right: impl FnOnce() -> Result<CellValue, WorldError>,
) -> Result<CellValue, WorldError> {
    if op == BinaryOp::Coalesce && !left.is_null() {
        return Ok(left);
    }
    // SQL: CASE evaluates a result only when its condition is TRUE.
    if op == BinaryOp::When {
        return if truth(left)? == Some(true) { right() } else { Ok(CellValue::Null) };
    }
    let right = right()?;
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
        BinaryOp::Like | BinaryOp::ILike => like(op, &left, &right),
        BinaryOp::Add => arithmetic(&left, &right, i128::checked_add, numeric_sum),
        BinaryOp::Sub => arithmetic(&left, &right, i128::checked_sub, numeric_difference),
        BinaryOp::Mul => arithmetic(&left, &right, i128::checked_mul, numeric_product),
        BinaryOp::Coalesce | BinaryOp::When => Ok(right),
    }
}

fn like(op: BinaryOp, left: &CellValue, right: &CellValue) -> Result<CellValue, WorldError> {
    let Some((value, source)) = text_operands(left, right)? else {
        return Ok(CellValue::Null);
    };
    let pattern = op
        .pattern_case()
        .and_then(|case| TextPattern::parse(case, source))
        .ok_or_else(|| not_comparable(left, right))?;
    Ok(CellValue::Bool(pattern.matches(value)))
}

fn text_before(left: &CellValue, right: &CellValue) -> Result<CellValue, WorldError> {
    let operands = text_operands(left, right)?;
    Ok(operands.map_or(CellValue::Null, |(a, b)| CellValue::Bool(a < b)))
}

// SQL: text comparisons and pattern matches are NULL when an operand is NULL.
fn text_operands<'a>(
    left: &'a CellValue,
    right: &'a CellValue,
) -> Result<Option<(&'a str, &'a str)>, WorldError> {
    if left.is_null() || right.is_null() {
        return Ok(None);
    }
    let (CellValue::Text(left_text), CellValue::Text(right_text)) = (left, right) else {
        return Err(not_comparable(left, right));
    };
    Ok(Some((left_text.as_str(), right_text.as_str())))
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

// SQL: three-valued AND: FALSE wins over NULL, so NULL AND FALSE is FALSE and NULL AND TRUE is NULL.
fn kleene_and(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    if left == Some(false) || right == Some(false) {
        return Some(false);
    }
    Some(left? && right?)
}

// SQL: three-valued OR: TRUE wins over NULL, so NULL OR TRUE is TRUE and NULL OR FALSE is NULL.
fn kleene_or(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    if left == Some(true) || right == Some(true) {
        return Some(true);
    }
    Some(left? || right?)
}

// SQL: = and <> are NULL when an operand is NULL; numeric equality holds across int and numeric.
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

// SQL: `<` evaluates to UNKNOWN (NULL) when either bound is NULL, so a NULL bound is never `<`.
pub(crate) fn strictly_less(left: &CellValue, right: &CellValue) -> Result<bool, WorldError> {
    Ok(order(left, right)? == Some(Ordering::Less))
}

// SQL: <, <=, > and >= are NULL when an operand is NULL.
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
    let is_numeric = |value: &CellValue| value.sql_type() == Some(SqlType::Numeric);
    if !is_numeric(left) && !is_numeric(right) {
        return Ok(None);
    }
    let (Some(left_number), Some(right_number)) = (promoted(left), promoted(right)) else {
        return Err(not_comparable(left, right));
    };
    Ok(Some((left_number, right_number)))
}

// PostgreSQL: orders numerics as -Infinity < finite values < Infinity < NaN, and NaN equals NaN.
fn numeric_order(left: &Numeric, right: &Numeric) -> Result<Ordering, WorldError> {
    let (Numeric::Finite(left_decimal), Numeric::Finite(right_decimal)) = (left, right) else {
        return Ok(left.cmp(right));
    };
    Total::of_decimal(left_decimal)?.compare(Total::of_decimal(right_decimal)?)
}

// PostgreSQL: casts an int operand to numeric exactly when the other operand is numeric.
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
        // SQL: arithmetic on NULL is NULL.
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

fn cast(
    value: CellValue,
    convert: impl FnOnce(&Numeric) -> Result<CellValue, WorldError>,
) -> Result<CellValue, WorldError> {
    // SQL: a cast of NULL is NULL.
    if value.is_null() {
        return Ok(CellValue::Null);
    }
    let CellValue::Numeric(number) = &value else {
        return Err(WorldError::NotArithmetic { value });
    };
    convert(number)
}

// PostgreSQL: integers hold no NaN or infinity, so casting one raises an error.
fn rounded_to_int(number: &Numeric) -> Result<CellValue, WorldError> {
    let Numeric::Finite(decimal) = number else {
        return Err(WorldError::CastRaises { value: number.clone() });
    };
    let rounded = decimal.round_to_scale(0).ok().and_then(|whole| whole.to_i128_if_integer());
    rounded.map(CellValue::Int).ok_or(WorldError::Overflow)
}

// SQL: arithmetic is NULL when an operand is NULL; int with numeric computes in numeric.
fn arithmetic(
    left: &CellValue,
    right: &CellValue,
    ints: fn(i128, i128) -> Option<i128>,
    numerics: fn(&Numeric, &Numeric) -> Result<Numeric, WorldError>,
) -> Result<CellValue, WorldError> {
    if left.is_null() || right.is_null() {
        return Ok(CellValue::Null);
    }
    if let (CellValue::Int(left_units), CellValue::Int(right_units)) = (left, right) {
        return ints(*left_units, *right_units).map(CellValue::Int).ok_or(WorldError::Overflow);
    }
    let (Some(left_number), Some(right_number)) = (promoted(left), promoted(right)) else {
        let value = if promoted(left).is_some() { right } else { left };
        return Err(WorldError::NotArithmetic { value: value.clone() });
    };
    numerics(&left_number, &right_number).map(CellValue::Numeric)
}

// PostgreSQL: numeric a - b equals a + (-b), so Infinity - Infinity is NaN.
fn numeric_difference(left: &Numeric, right: &Numeric) -> Result<Numeric, WorldError> {
    numeric_sum(left, &right.negate())
}

// PostgreSQL: numeric addition is NaN when an operand is NaN or the operands are opposite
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

// PostgreSQL: numeric multiplication is NaN when an operand is NaN or an infinity meets zero,
// an infinity with the sign of the product when an operand is one, and the product otherwise.
fn numeric_product(left: &Numeric, right: &Numeric) -> Result<Numeric, WorldError> {
    if let (Numeric::Finite(left), Numeric::Finite(right)) = (left, right) {
        let product = Total::of_decimal(left)?.times(Total::of_decimal(right)?)?;
        return Ok(Numeric::Finite(product.to_decimal()?));
    }
    let signs = [left, right].map(|number| number.cmp(&Numeric::zero()));
    if [left, right].contains(&&Numeric::NaN) || signs.contains(&Ordering::Equal) {
        return Ok(Numeric::NaN);
    }
    Ok(if signs[0] == signs[1] { Numeric::Infinity } else { Numeric::NegInfinity })
}

#[cfg(test)]
mod tests {
    use sqlws_ir::BinaryOp::{Add, And, Coalesce, Gte, Lte, Mul, Or, Sub, TextBefore, When};
    use sqlws_ir::UnaryOp::{CastToInt, CastToNumeric, IsNotNull, IsNull, Neg, Not};
    use sqlws_ir::temporal::MICROS_PER_DAY;
    use sqlws_ir::{
        CaseBranch, CellValue, CivilDate, ColumnName, ColumnRef, Date, Literal, Numeric,
        NumericTypmod, Row, ScalarExpression, TableName, TimeOp, TimeStep, Timestamp, UnaryOp,
    };

    use super::{passes, strictly_less};
    use crate::shared::logic::{eq, gt, int, lt, neq};
    use crate::shared::world::WorldError;
    use crate::testing::{binary, column, unary};

    type Case = (ScalarExpression, Result<bool, WorldError>);

    const NULL: ScalarExpression = ScalarExpression::Literal(Literal::Null);
    const TRUE: ScalarExpression = ScalarExpression::Literal(Literal::Bool(true));
    const FALSE: ScalarExpression = ScalarExpression::Literal(Literal::Bool(false));

    struct OnRow<'a>(&'a [(&'a str, CellValue)]);

    #[test]
    fn replay_requires_a_matching_assignment_and_reuses_it() {
        let position = std::num::NonZeroUsize::MIN;
        let parameter = ScalarExpression::Parameter(sqlws_ir::Parameter {
            position,
            ty: sqlws_ir::SqlType::Int,
            nullable: false,
        });
        let condition = eq(parameter.clone(), parameter);
        let row = Row::default();
        assert_eq!(
            passes(&condition, &[], &row, None),
            Err(WorldError::MissingParameter(position))
        );
        for value in [CellValue::Null, CellValue::Bool(false)] {
            let params = [(position, value)].into();
            assert_eq!(
                passes(&condition, &[], &row, Some(&params)),
                Err(WorldError::InvalidParameter(position))
            );
        }
        let params = [(position, CellValue::Int(42))].into();
        assert_eq!(passes(&condition, &[], &row, Some(&params)), Ok(true));
    }

    #[test]
    fn coalesce_reads_a_parameter_only_when_it_needs_it() {
        let position = std::num::NonZeroUsize::MIN;
        let parameter = ScalarExpression::Parameter(sqlws_ir::Parameter {
            position,
            ty: sqlws_ir::SqlType::Bool,
            nullable: true,
        });
        let first = binary(Coalesce, parameter.clone(), TRUE);
        let fallback = |left| binary(Coalesce, left, parameter.clone());
        let missing = || Err(WorldError::MissingParameter(position));
        let assigned = |value| Some(sqlws_ir::ParameterValues::from([(position, value)]));
        let cases = [
            (first.clone(), assigned(CellValue::Null), Ok(true)),
            (first.clone(), assigned(CellValue::Bool(false)), Ok(false)),
            (first, None, missing()),
            (fallback(TRUE), None, Ok(true)),
            (fallback(NULL), None, missing()),
            (fallback(NULL), assigned(CellValue::Bool(true)), Ok(true)),
        ];
        for (condition, params, expected) in cases {
            let verdict = passes(&condition, &[], &Row::default(), params.as_ref());
            assert_eq!(verdict, expected, "{condition} with {params:?}");
        }
    }

    impl OnRow<'_> {
        fn check(&self, cases: impl IntoIterator<Item = Case>) {
            let columns: Vec<ColumnName> =
                self.0.iter().map(|(name, _)| ColumnName::new(*name)).collect();
            let row = Row { cells: self.0.iter().map(|(_, cell)| cell.clone()).collect() };
            for (condition, expected) in cases {
                assert_eq!(passes(&condition, &columns, &row, None), expected, "{condition}");
            }
        }
    }

    fn literal(value: Literal) -> ScalarExpression {
        ScalarExpression::Literal(value)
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

    fn text_cell(value: &str) -> CellValue {
        CellValue::Text(value.to_owned())
    }

    fn not_comparable(left: CellValue, right: CellValue) -> Result<bool, WorldError> {
        Err(WorldError::NotComparable { left, right })
    }

    #[test]
    fn coalesce_uses_the_fallback_only_for_null() {
        let coalesce = |left, right| binary(Coalesce, left, right);
        let nickname = || coalesce(column("nickname"), text("unknown"));
        OnRow(&[("nickname", CellValue::Null)]).check([
            (eq(nickname(), text("unknown")), Ok(true)),
            (unary(IsNull, coalesce(NULL, NULL)), Ok(true)),
            (coalesce(FALSE, TRUE), Ok(false)),
            (eq(coalesce(number("NaN"), number("0")), number("NaN")), Ok(true)),
        ]);
        assert!(matches!(
            sqlws_ir::expression_type(&sqlws_ir::OutputSchema::default(), &coalesce(TRUE, int(0))),
            Err(sqlws_ir::IrError::TypeMismatch { .. })
        ));
        OnRow(&[("nickname", text_cell("Ada"))]).check([(eq(nickname(), text("Ada")), Ok(true))]);
    }

    #[test]
    fn coalesce_skips_an_unused_overflowing_fallback() {
        let row =
            OnRow(&[("v", CellValue::Numeric(numeric("99999999999999999999999999999999999999")))]);
        let sum = binary(Add, column("v"), column("v"));
        let fallback = eq(sum, column("v"));
        row.check([
            (binary(Coalesce, TRUE, fallback.clone()), Ok(true)),
            (binary(Coalesce, FALSE, fallback.clone()), Ok(false)),
            (binary(Coalesce, NULL, fallback), Err(WorldError::Overflow)),
        ]);
    }

    fn case<const N: usize>(
        branches: [(ScalarExpression, ScalarExpression); N],
        otherwise: ScalarExpression,
    ) -> ScalarExpression {
        let branches = branches.map(|(condition, value)| CaseBranch { condition, value }).into();
        ScalarExpression::Case { branches, otherwise: Box::new(otherwise) }
    }

    #[test]
    fn case_returns_the_first_true_branch_and_passes_over_false_and_null() {
        let v_is = |value| eq(column("v"), value);
        OnRow(&[("v", CellValue::Int(1))]).check([
            (eq(case([(TRUE, int(1)), (TRUE, int(2))], int(3)), int(1)), Ok(true)),
            (eq(case([(FALSE, int(1)), (NULL, int(2))], int(3)), int(3)), Ok(true)),
            (eq(case([(v_is(NULL), int(1)), (v_is(int(1)), int(2))], NULL), int(2)), Ok(true)),
            (unary(IsNull, case([(TRUE, NULL)], int(3))), Ok(true)),
            (unary(IsNull, case([(FALSE, int(1))], NULL)), Ok(true)),
            (
                case([(int(1), TRUE)], TRUE),
                Err(WorldError::NotBoolean { value: CellValue::Int(1) }),
            ),
        ]);
    }

    #[test]
    fn case_overflows_only_in_a_part_it_evaluates() {
        let row =
            OnRow(&[("v", CellValue::Numeric(numeric("99999999999999999999999999999999999999")))]);
        let overflow = || eq(binary(Add, column("v"), column("v")), column("v"));
        row.check([
            (case([(TRUE, TRUE), (overflow(), FALSE)], overflow()), Ok(true)),
            (case([(FALSE, overflow()), (NULL, overflow())], TRUE), Ok(true)),
            (case([(TRUE, overflow())], TRUE), Err(WorldError::Overflow)),
            (case([(FALSE, TRUE)], overflow()), Err(WorldError::Overflow)),
            (case([(overflow(), TRUE)], TRUE), Err(WorldError::Overflow)),
        ]);
    }

    #[test]
    fn time_functions_keep_null_and_overflow_past_the_last_timestamp() {
        let next_day = || UnaryOp::Time(TimeOp::Map(TimeStep::AddMicros(MICROS_PER_DAY).into()));
        let start = Timestamp::from_micros(0).unwrap();
        let tomorrow = start.checked_add_micros(MICROS_PER_DAY).unwrap();
        let is_tomorrow =
            || eq(unary(next_day(), column("at")), literal(Literal::Timestamp(tomorrow)));
        for (cell, expected) in [
            (CellValue::Timestamp(start), Ok(true)),
            (CellValue::Timestamp(tomorrow), Ok(false)),
            (CellValue::Timestamp(Timestamp::INFINITY), Ok(false)),
            (CellValue::Null, Ok(false)),
            (CellValue::Timestamp(Timestamp::MAX), Err(WorldError::Overflow)),
        ] {
            OnRow(&[("at", cell)]).check([(is_tomorrow(), expected)]);
        }
    }

    #[test]
    fn a_conditional_value_is_read_only_when_its_condition_is_true() {
        let row =
            OnRow(&[("v", CellValue::Numeric(numeric("99999999999999999999999999999999999999")))]);
        let sum = || binary(Add, column("v"), column("v"));
        let when = |condition, value| binary(When, condition, value);
        row.check([
            (when(TRUE, TRUE), Ok(true)),
            (when(TRUE, FALSE), Ok(false)),
            (unary(IsNull, when(TRUE, NULL)), Ok(true)),
            (unary(IsNull, when(FALSE, sum())), Ok(true)),
            (unary(IsNull, when(NULL, sum())), Ok(true)),
            (unary(IsNull, when(TRUE, sum())), Err(WorldError::Overflow)),
            (eq(when(TRUE, column("v")), column("v")), Ok(true)),
            (when(int(1), TRUE), Err(WorldError::NotBoolean { value: CellValue::Int(1) })),
        ]);
    }

    #[test]
    fn kleene_logic_null_comparisons_and_text_order_follow_postgres() {
        let and = |left, right| binary(And, left, right);
        let or = |left, right| binary(Or, left, right);
        let not = |expr| unary(Not, expr);
        let a = || column("a");
        let before = |a, b| binary(TextBefore, text(a), text(b));
        let unknown = binary(TextBefore, NULL, text("end"));
        OnRow(&[]).check([
            (not(and(NULL, FALSE)), Ok(true)),
            (not(and(NULL, TRUE)), Ok(false)),
            (or(NULL, TRUE), Ok(true)),
            (not(or(NULL, FALSE)), Ok(false)),
            (and(FALSE, NULL), Ok(false)),
            (or(TRUE, NULL), Ok(true)),
            (not(NULL), Ok(false)),
            (before("", "a"), Ok(true)),
            (before("Z", "a"), Ok(true)),
            (before("é", "😀"), Ok(true)),
            (before("é", "z"), Ok(false)),
            (before("aa", "a"), Ok(false)),
            (before("a", "a"), Ok(false)),
            (unknown.clone(), Ok(false)),
            (unary(Not, unknown), Ok(false)),
        ]);
        OnRow(&[("f", CellValue::Null)])
            .check([(not(and(column("f"), FALSE)), Ok(true)), (or(column("f"), FALSE), Ok(false))]);
        OnRow(&[("a", CellValue::Null)]).check([
            (eq(a(), int(1)), Ok(false)),
            (not(eq(a(), int(1))), Ok(false)),
            (unary(IsNull, a()), Ok(true)),
            (unary(IsNotNull, a()), Ok(false)),
            (unary(IsNull, binary(Add, a(), int(1))), Ok(true)),
            (unary(IsNull, binary(Mul, a(), int(0))), Ok(true)),
            (unary(IsNull, binary(Mul, number("NaN"), a())), Ok(true)),
            (not(lt(a(), int(1))), Ok(false)),
            (not(neq(a(), int(1))), Ok(false)),
            (unary(IsNull, unary(Neg, a())), Ok(true)),
            (unary(IsNull, eq(NULL, a())), Ok(true)),
        ]);
    }

    #[test]
    fn numbers_promote_order_and_compute_like_postgres() {
        OnRow(&[]).check([
            (eq(int(2), number("2.0")), Ok(true)),
            (lt(number("-Infinity"), int(-5)), Ok(true)),
            (lt(number("Infinity"), number("NaN")), Ok(true)),
            (eq(number("NaN"), number("NaN")), Ok(true)),
            (gt(number("NaN"), number("Infinity")), Ok(true)),
            (lt(int(1), number("1.5")), Ok(true)),
            (binary(Gte, number("Infinity"), number("Infinity")), Ok(true)),
            (binary(Lte, number("0.10"), number("0.1")), Ok(true)),
            (neq(number("NaN"), number("Infinity")), Ok(true)),
            (eq(number("NaN"), int(0)), Ok(false)),
        ]);
        let results = [
            (binary(Add, number("Infinity"), unary(Neg, number("Infinity"))), "NaN"),
            (binary(Sub, number("Infinity"), int(1)), "Infinity"),
            (binary(Add, number("1.5"), int(1)), "2.5"),
            (binary(Sub, number("Infinity"), number("Infinity")), "NaN"),
            (binary(Sub, int(1), number("-Infinity")), "Infinity"),
            (binary(Add, number("NaN"), number("-Infinity")), "NaN"),
            (binary(Sub, number("0.3"), number("0.75")), "-0.45"),
        ];
        OnRow(&[])
            .check(results.map(|(result, expected)| (eq(result, number(expected)), Ok(true))));
        let minus_a = || unary(Neg, column("a"));
        OnRow(&[("a", CellValue::Int(3))]).check([(eq(minus_a(), int(-3)), Ok(true))]);
        let overflow = Err(WorldError::Overflow);
        let a_plus_one = eq(binary(Add, column("a"), int(1)), int(0));
        OnRow(&[("a", CellValue::Int(i128::MAX))]).check([(a_plus_one, overflow.clone())]);
        OnRow(&[("a", CellValue::Int(i128::MIN))]).check([
            (eq(minus_a(), int(0)), overflow.clone()),
            (lt(binary(Sub, column("a"), int(1)), int(0)), overflow),
        ]);
    }

    #[test]
    fn products_follow_postgres_for_every_kind_sign_and_type_pair() {
        let values = ["-Infinity", "-2.5", "0", "2.5", "Infinity", "NaN"];
        let products = [
            ["Infinity", "Infinity", "NaN", "-Infinity", "-Infinity", "NaN"],
            ["Infinity", "6.25", "0", "-6.25", "-Infinity", "NaN"],
            ["NaN", "0", "0", "0", "NaN", "NaN"],
            ["-Infinity", "-6.25", "0", "6.25", "Infinity", "NaN"],
            ["-Infinity", "-Infinity", "NaN", "Infinity", "Infinity", "NaN"],
            ["NaN", "NaN", "NaN", "NaN", "NaN", "NaN"],
        ];
        for (left, row) in values.into_iter().zip(products) {
            OnRow(&[]).check(values.into_iter().zip(row).map(|(right, product)| {
                (eq(binary(Mul, number(left), number(right)), number(product)), Ok(true))
            }));
        }
        OnRow(&[]).check([
            (eq(binary(Mul, int(-3), int(4)), int(-12)), Ok(true)),
            (eq(binary(Mul, int(3), number("1.25")), number("3.75")), Ok(true)),
            (eq(binary(Mul, number("-Infinity"), int(-2)), number("Infinity")), Ok(true)),
            (eq(binary(Mul, int(0), number("Infinity")), number("NaN")), Ok(true)),
        ]);
        let doubled = eq(binary(Mul, column("a"), int(2)), int(0));
        for largest in
            [CellValue::Int(i128::MAX), CellValue::Numeric(Numeric::from_i128(i128::MAX))]
        {
            OnRow(&[("a", largest)]).check([(doubled.clone(), Err(WorldError::Overflow))]);
        }
    }

    #[test]
    fn casts_round_half_away_from_zero_and_reject_values_the_type_cannot_hold() {
        let fixed = |precision, scale| {
            CastToNumeric(NumericTypmod::new(precision, scale).expect("a valid typmod"))
        };
        let results = [
            (CastToInt, "2.5", "3"),
            (CastToInt, "-2.5", "-3"),
            (CastToInt, "2.4", "2"),
            (CastToInt, "-0.4", "0"),
            (fixed(3, 2), "1.005", "1.01"),
            (fixed(3, 2), "-1.005", "-1.01"),
            (fixed(3, 2), "9.994", "9.99"),
            (fixed(3, 2), "NaN", "NaN"),
            (fixed(2, -3), "12500", "13000"),
            (fixed(2, -3), "499", "0"),
        ];
        OnRow(&[]).check(results.map(|(cast, operand, expected)| {
            (eq(unary(cast, number(operand)), number(expected)), Ok(true))
        }));
        let raising = [
            (CastToInt, "NaN"),
            (CastToInt, "Infinity"),
            (CastToInt, "-Infinity"),
            (fixed(3, 2), "9.995"),
            (fixed(3, 2), "-9.995"),
            (fixed(3, 2), "Infinity"),
            (fixed(3, 2), "-Infinity"),
            (fixed(2, -3), "99500"),
        ];
        OnRow(&[]).check(raising.map(|(cast, operand)| {
            let error = WorldError::CastRaises { value: numeric(operand) };
            (unary(IsNull, unary(cast, number(operand))), Err(error))
        }));
        let too_wide = number(&"9".repeat(40));
        OnRow(&[("missing", CellValue::Null)]).check([
            (unary(IsNull, unary(CastToInt, column("missing"))), Ok(true)),
            (unary(IsNull, unary(fixed(3, 2), column("missing"))), Ok(true)),
            (unary(IsNull, unary(CastToInt, too_wide)), Err(WorldError::Overflow)),
            (
                unary(IsNull, unary(CastToInt, text("1"))),
                Err(WorldError::NotArithmetic { value: text_cell("1") }),
            ),
        ]);
    }

    #[test]
    fn values_compare_and_compute_only_within_their_types_and_columns() {
        let (at, later) = (Timestamp::from_micros(0).unwrap(), Timestamp::from_micros(1).unwrap());
        let date =
            |day| literal(Literal::Date(Date::from_civil(CivilDate::new(2024, 1, day)).unwrap()));
        let (timestamp, timestamptz) = (Literal::Timestamp, Literal::TimestampTz);
        let opaque = || CellValue::Opaque("v0".to_owned());
        let not_arithmetic = |value| Err(WorldError::NotArithmetic { value });
        let not_boolean = |value| Err(WorldError::NotBoolean { value });
        OnRow(&[]).check([
            (lt(date(1), date(2)), Ok(true)),
            (binary(Gte, date(1), date(2)), Ok(false)),
            (
                lt(literal(timestamp(at)), literal(timestamptz(at))),
                not_comparable(CellValue::Timestamp(at), CellValue::TimestampTz(at)),
            ),
            (lt(literal(timestamptz(at)), literal(timestamptz(later))), Ok(true)),
            (eq(text("a"), text("a")), Ok(true)),
            (lt(text("a"), text("b")), not_comparable(text_cell("a"), text_cell("b"))),
            (neq(TRUE, FALSE), Ok(true)),
            (eq(int(1), text("1")), not_comparable(CellValue::Int(1), text_cell("1"))),
            (
                lt(number("1.5"), TRUE),
                not_comparable(CellValue::Numeric(numeric("1.5")), CellValue::Bool(true)),
            ),
            (eq(binary(Add, text("a"), int(1)), int(1)), not_arithmetic(text_cell("a"))),
            (eq(binary(Sub, number("1"), TRUE), int(1)), not_arithmetic(CellValue::Bool(true))),
            (unary(Not, int(1)), not_boolean(CellValue::Int(1))),
            (binary(Add, int(1), int(1)), not_boolean(CellValue::Int(2))),
            (binary(Or, TRUE, number("2.5")), not_boolean(CellValue::Numeric(numeric("2.5")))),
        ]);
        OnRow(&[("v", opaque()), ("w", opaque())]).check([
            (eq(column("v"), column("w")), Ok(true)),
            (gt(column("v"), column("w")), not_comparable(opaque(), opaque())),
        ]);
        let qualified = ColumnRef::qualified(TableName::public("t"), ColumnName::new("a"));
        let missing = Err(WorldError::MissingColumn(ColumnName::new("zz")));
        OnRow(&[("a", CellValue::Int(1))]).check([(eq(column("zz"), int(1)), missing)]);
        OnRow(&[("b", CellValue::Int(2)), ("a", CellValue::Int(1))])
            .check([(eq(ScalarExpression::Column(qualified), int(1)), Ok(true))]);
    }

    #[test]
    fn strictly_less_handles_nulls_and_all_orderable_types() {
        let decimal = |text| CellValue::Numeric(numeric(text));
        let day = |day| CellValue::Date(Date::from_civil(CivilDate::new(2026, 11, day)).unwrap());
        let (at, later) = (Timestamp::from_micros(0).unwrap(), Timestamp::from_micros(1).unwrap());
        let cases = [
            (CellValue::Null, CellValue::Int(2), Ok(false)),
            (CellValue::Int(2), CellValue::Null, Ok(false)),
            (CellValue::Null, CellValue::Null, Ok(false)),
            (CellValue::Int(2), CellValue::Int(2), Ok(false)),
            (CellValue::Int(3), CellValue::Int(2), Ok(false)),
            (CellValue::Int(1), CellValue::Int(2), Ok(true)),
            (CellValue::Int(2), decimal("2.5"), Ok(true)),
            (CellValue::Int(2), decimal("2.0"), Ok(false)),
            (decimal("1.5"), CellValue::Int(2), Ok(true)),
            (CellValue::Int(10), decimal("NaN"), Ok(true)),
            (decimal("NaN"), decimal("NaN"), Ok(false)),
            (decimal("-Infinity"), decimal("Infinity"), Ok(true)),
            (day(1), day(5), Ok(true)),
            (day(5), day(5), Ok(false)),
            (CellValue::Timestamp(at), CellValue::Timestamp(later), Ok(true)),
            (CellValue::Timestamp(later), CellValue::Timestamp(at), Ok(false)),
            (CellValue::TimestampTz(Timestamp::NEG_INFINITY), CellValue::TimestampTz(at), Ok(true)),
            (CellValue::Null, text_cell("a"), Ok(false)),
            (text_cell("a"), text_cell("b"), not_comparable(text_cell("a"), text_cell("b"))),
        ];
        for (left, right, expected) in cases {
            assert_eq!(strictly_less(&left, &right), expected, "{left:?} < {right:?}");
        }
    }
}
