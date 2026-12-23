//! The rows on which a division raises an error, and the laws that error leaves open.

use sqlws_ir::{
    BinaryOp, CellValue, ColumnName, IrError, JoinKind, Literal, Message, Numeric, ParameterValues,
    Piece, Prerequisite, Probe, RelationalExpression, Row, ScalarExpression, StatementErrors,
    ZeroDivisorSite,
};

use crate::host::HostError;
use crate::law::LawError;
use crate::relation::{ProjectedNumber, Relation};
use crate::shared::bag;
use crate::shared::eval::evaluate;
use crate::shared::logic::{TwoValued, all, always, eq, int, is_true, neq, not};
use crate::shared::world::{World, WorldError};
use crate::site::Site;

const NUMERATOR: &str = "numerator";
const DENOMINATOR: &str = "denominator";
const GUARD: &str = "null_if";

/// One plan for each division a statement evaluates, with a row for each zero divisor.
#[derive(Debug)]
pub(crate) struct Raising<'c>(Vec<Relation<'c>>);

impl<'c> Raising<'c> {
    pub(crate) fn of_query(site: &Site<'c>) -> Result<Self, LawError> {
        Self::bind(site.subject, site.host.zero_divisors())
    }

    pub(crate) fn of_reference(
        site: &Site<'c>,
        name: &str,
        reference: &Relation<'c>,
    ) -> Result<Self, LawError> {
        Self::bind(reference, site.host.reference_zero_divisors(name))
    }

    fn bind(
        statement: &Relation<'c>,
        divisions: Result<&[ZeroDivisorSite], HostError>,
    ) -> Result<Self, LawError> {
        let divisions = match divisions {
            Err(HostError::MissingOperands) if !divides(statement.plan()) => &[],
            divisions => divisions?,
        };
        let raising = divisions.iter().map(|division| {
            let rows = statement.beside(division.rows.clone())?;
            Ok(DivisionCheck::bind(division, &rows)?.raising(&rows)?)
        });
        Ok(Self(raising.collect::<Result<_, LawError>>()?))
    }

    pub(crate) fn rows(&self) -> &[Relation<'c>] {
        &self.0
    }

    /// The errors of these statements, with the ones that leave a law open.
    pub(crate) fn errors(
        statements: impl IntoIterator<Item = Self>,
        unfinished: Option<Prerequisite>,
    ) -> Option<StatementErrors> {
        let rows: Vec<_> = statements
            .into_iter()
            .flat_map(|statement| statement.0)
            .map(Relation::into_plan)
            .collect();
        (!rows.is_empty()).then_some(StatementErrors { rows, unfinished })
    }

    /// Probes that find a LIMIT tie which decides whether a division raises.
    pub(crate) fn ties(&self) -> Result<Vec<Probe>, LawError> {
        let probes = self.0.iter().map(bag::alternatives).collect::<Result<Vec<_>, _>>()?;
        Ok(probes.into_iter().flatten().collect())
    }

    /// Inputs on which this statement raises and `other` does not.
    pub(crate) fn alone(&self, other: &Self) -> Result<Vec<Probe>, LawError> {
        let probes = self.0.iter().map(|rows| {
            let rows = other.0.iter().try_fold(rows.clone(), |rows, other| {
                rows.join(JoinKind::Anti, other.clone(), always())
            })?;
            Ok(open_probe(rows))
        });
        probes.collect()
    }
}

/// A probe whose rows leave a law open. The prerequisite that holds it gives the reason.
pub(crate) fn open_probe(rows: Relation<'_>) -> Probe {
    Probe { rows: rows.into_plan(), says: Message(Vec::new()) }
}

fn divides(plan: &RelationalExpression) -> bool {
    plan.scalar_nodes().into_iter().any(|node| {
        matches!(node, ScalarExpression::Binary { op: BinaryOp::Div(_) | BinaryOp::Rem, .. })
    })
}

pub(crate) fn operands_raise(columns: &[ColumnName], row: &Row) -> bool {
    match (columns, row.cells.as_slice()) {
        ([n, d], [num, den]) if n.as_str() == NUMERATOR && d.as_str() == DENOMINATOR => {
            division_by_zero(num, den, None)
        }
        ([n, d, g], [num, den, guard])
            if n.as_str() == NUMERATOR && d.as_str() == DENOMINATOR && g.as_str() == GUARD =>
        {
            division_by_zero(num, den, Some(guard))
        }
        _ => false,
    }
}

#[derive(Debug)]
enum Evaluation {
    Constant,
    PerRow,
}

#[derive(Debug)]
pub(crate) struct DivisionCheck {
    expression: String,
    evaluation: Evaluation,
    numerator: ScalarExpression,
    denominator: ScalarExpression,
    null_if: Option<ScalarExpression>,
}

impl DivisionCheck {
    pub(crate) fn bind(division: &ZeroDivisorSite, rows: &Relation<'_>) -> Result<Self, LawError> {
        use ProjectedNumber::{Constant, NullOrRow, ParameterDependent, PerRow};

        let operand = |name: &ColumnName| {
            let actual = rows.column_type(name)?;
            if !actual.is_numeric() {
                return Err(LawError::OperandType {
                    expression: division.expression.clone(),
                    actual,
                });
            }
            rows.projected_number(name).ok_or_else(|| HostError::MissingOperands.into())
        };
        let numerator = operand(&division.numerator)?;
        let denominator = operand(&division.denominator)?;
        let guard = division.null_if.as_ref().map(operand).transpose()?;
        let expression = division.expression.clone();
        if matches!(numerator, PerRow | NullOrRow)
            || matches!(denominator, PerRow | NullOrRow)
            || matches!(guard, Some(PerRow))
        {
            return Ok(Self {
                expression,
                numerator: rows.col(&division.numerator)?,
                denominator: rows.col(&division.denominator)?,
                null_if: division.null_if.as_ref().map(|name| rows.col(name)).transpose()?,
                evaluation: Evaluation::PerRow,
            });
        }
        let constant = |value| match value {
            Constant(expr) => Ok(expr),
            ParameterDependent | NullOrRow | PerRow => {
                Err(LawError::ParameterDependentEvaluation {
                    expression: division.expression.clone(),
                })
            }
        };
        Ok(Self {
            expression,
            numerator: constant(numerator)?,
            denominator: constant(denominator)?,
            null_if: guard.map(constant).transpose()?,
            evaluation: Evaluation::Constant,
        })
    }

    fn fails(&self) -> TwoValued {
        // PostgreSQL: returns NaN for numeric NaN / 0, but infinity / 0 raises division by zero.
        let nan = ScalarExpression::Literal(Literal::Numeric(Numeric::NaN));
        let evaluated = is_true(neq(self.numerator.clone(), nan));
        let zero = is_true(eq(self.denominator.clone(), int(0)));
        let unguarded = self.null_if.iter().map(|guard| not(is_true(eq(guard.clone(), int(0)))));
        all([evaluated, zero].into_iter().chain(unguarded))
    }

    /// The operands of every evaluation that raises.
    fn raising<'c>(&self, result: &Relation<'c>) -> Result<Relation<'c>, IrError> {
        // PostgreSQL: may fold a constant division during planning, even for an empty result.
        let rows = match self.evaluation {
            Evaluation::Constant => result.clone().count_rows(ColumnName::new("rows"))?,
            Evaluation::PerRow => result.clone(),
        };
        let mut values = vec![
            (self.numerator.clone(), ColumnName::new(NUMERATOR)),
            (self.denominator.clone(), ColumnName::new(DENOMINATOR)),
        ];
        if let Some(guard) = &self.null_if {
            values.push((guard.clone(), ColumnName::new(GUARD)));
        }
        rows.filter(self.fails())?.project(values)
    }

    pub(crate) fn probe(&self, result: &Relation<'_>) -> Result<Probe, IrError> {
        let rows = self.raising(result)?.into_plan();
        let says = Message(vec![
            Piece::Text(format!("division by zero in {} (numerator = ", self.expression)),
            Piece::Value(ColumnName::new(NUMERATOR)),
            Piece::Text(", denominator = ".to_owned()),
            Piece::Value(ColumnName::new(DENOMINATOR)),
            Piece::Text(")".to_owned()),
        ]);
        Ok(Probe { rows, says })
    }

    pub(crate) fn holds(&self, world: &World<'_>, index: usize) -> Result<bool, WorldError> {
        let parameters = world.parameters();
        if matches!(self.evaluation, Evaluation::Constant) {
            return self.safe_row(&[], &Row::default(), parameters);
        }
        let result = world.operands(index)?;
        for row in &result.rows {
            if !self.safe_row(&result.columns, row, parameters)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn safe_row(
        &self,
        columns: &[ColumnName],
        row: &Row,
        parameters: Option<&ParameterValues>,
    ) -> Result<bool, WorldError> {
        let value = |expr| evaluate(expr, columns, row, parameters);
        let numerator = value(&self.numerator)?;
        let denominator = value(&self.denominator)?;
        let guard = self.null_if.as_ref().map(value).transpose()?;
        Ok(!division_by_zero(&numerator, &denominator, guard.as_ref()))
    }
}

fn division_by_zero(
    numerator: &CellValue,
    denominator: &CellValue,
    guard: Option<&CellValue>,
) -> bool {
    let zero = |value: &CellValue| {
        matches!(value, CellValue::Int(0))
            || matches!(value, CellValue::Numeric(Numeric::Finite(n)) if n.is_zero())
    };
    !matches!(numerator, CellValue::Null | CellValue::Numeric(Numeric::NaN))
        && zero(denominator)
        && !guard.is_some_and(zero)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::num::NonZeroUsize;

    use sqlws_ir::{Parameter, SqlType};

    use super::*;
    use crate::testing::{coalesce, column, plus, schema_catalog, table_instance, table_relation};

    const POSITION: NonZeroUsize = NonZeroUsize::MIN;

    fn input() -> ScalarExpression {
        let ty = SqlType::Int;
        ScalarExpression::Parameter(Parameter { position: POSITION, ty, nullable: true })
    }

    fn input_or(fallback: ScalarExpression) -> ScalarExpression {
        coalesce(input(), fallback)
    }

    fn bound(
        numerator: ScalarExpression,
        denominator: ScalarExpression,
        guard: Option<ScalarExpression>,
    ) -> Result<DivisionCheck, LawError> {
        let catalog = schema_catalog(&["t: a int, b int"]);
        let [n, d, g] = ["n", "d", "g"].map(ColumnName::new);
        let null_if = guard.is_some().then(|| g.clone());
        let mut items = vec![(numerator, n.clone()), (denominator, d.clone())];
        items.extend(guard.map(|guard| (guard, g)));
        let rows = table_relation(&catalog, "t").project(items)?;
        let expression = "n / d".to_owned();
        let division = ZeroDivisorSite {
            expression,
            rows: rows.plan().clone(),
            numerator: n,
            denominator: d,
            null_if,
        };
        DivisionCheck::bind(&division, &rows)
    }

    fn verdict(
        check: &DivisionCheck,
        rows: &str,
        value: Option<CellValue>,
    ) -> Result<bool, WorldError> {
        let (subject, tables) = (table_instance("n d", rows), BTreeMap::new());
        let parameters = value.map(|value| ParameterValues::from([(POSITION, value)]));
        let operands = [subject.clone()];
        let world = World::new(&subject, &tables).with_operands(&operands);
        check.holds(&parameters.as_ref().map_or(world, |values| world.with_parameters(values)), 0)
    }

    #[test]
    fn a_constant_divisor_replays_its_parameter_even_without_rows() {
        let zero = || Some(CellValue::Int(0));
        let five = || Some(CellValue::Int(5));
        let null = || Some(CellValue::Null);
        let missing = || Err(WorldError::MissingParameter(POSITION));
        let mistyped = Some(CellValue::Bool(false));
        let cases = [
            (input(), None, zero(), Ok(false)),
            (input(), None, five(), Ok(true)),
            (input(), None, null(), Ok(true)),
            (input(), None, None, missing()),
            (input(), None, mistyped, Err(WorldError::InvalidParameter(POSITION))),
            (input_or(int(0)), None, null(), Ok(false)),
            (input_or(int(0)), None, zero(), Ok(false)),
            (input_or(int(0)), None, five(), Ok(true)),
            (input_or(int(1)), None, null(), Ok(true)),
            (input(), Some(int(0)), zero(), Ok(true)),
            (input(), Some(int(1)), zero(), Ok(false)),
            (input(), Some(int(0)), None, missing()),
        ];
        for (denominator, guard, value, expected) in cases {
            let text = format!("100 / {denominator}, null_if {guard:?}, {value:?}");
            let check = bound(int(100), denominator, guard).unwrap();
            for rows in ["", "100 5, 100 5"] {
                assert_eq!(verdict(&check, rows, value.clone()), expected, "{text} on {rows:?}");
            }
        }
    }

    #[test]
    fn a_row_dependent_division_reads_the_projected_operands() {
        for denominator in [input(), input_or(column("b"))] {
            let check = bound(column("a"), denominator, None).unwrap();
            let cases = [("", true), ("7 0, 7 0", false), ("NULL 0", true), ("7 NULL, 0 5", true)];
            for (rows, expected) in cases {
                assert_eq!(verdict(&check, rows, None), Ok(expected), "{rows:?}");
            }
        }
    }

    #[test]
    fn refuses_a_constant_division_that_folds_only_for_some_parameters() {
        let refused =
            Some(LawError::ParameterDependentEvaluation { expression: "n / d".to_owned() });
        let mixed = || input_or(column("b"));
        assert_eq!(bound(int(100), mixed(), None).err(), refused);
        assert_eq!(bound(mixed(), int(0), None).err(), refused);
        assert_eq!(bound(int(100), input(), Some(mixed())).err(), refused);
        let nullable_sum = || plus(column("b"), input());
        assert_eq!(bound(int(100), input(), Some(nullable_sum())).err(), refused);
        assert!(bound(int(100), nullable_sum(), None).is_ok());
    }
}
