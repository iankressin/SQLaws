use sqlws_ir::{
    CellValue, ColumnName, IrError, Literal, Message, Numeric, ParameterValues, Piece, Probe, Row,
    ScalarExpression, ZeroDivisorSite,
};

use crate::call::{Args, Call};
use crate::example::{Example, QueryCase, int_table, select_where};
use crate::host::HostError;
use crate::law::{Evidence, Law, LawDoc, LawError};
use crate::params::{Params, SubjectFields};
use crate::relation::{Planned, ProjectedNumber, Relation};
use crate::shared::eval::{evaluate, passes};
use crate::shared::logic::{TwoValued, all, always, eq, int, is_true, neq, not};
use crate::shared::world::{World, WorldError};
use crate::site::Site;

const NUMERATOR: &str = "numerator";
const DENOMINATOR: &str = "denominator";
const GUARD: &str = "null_if";

#[derive(Debug)]
pub(crate) struct SafeDivision {
    checks: Vec<DivisionCheck>,
}

impl Law for SafeDivision {
    const EVIDENCE: Evidence = Evidence::Operands { key: "division", title: "Division operands" };

    const DOC: LawDoc = LawDoc {
        name: "safe_division",
        meaning: "Checks that evaluated integer and numeric divisions cannot raise a division-by-zero error. A NULL operand skips the division. Does not check overflow or the value of a quotient.",
    };

    const PARAMS: Params = Params { positional: &[], options: &[], subject: SubjectFields::TABLE };

    fn bind(_args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let zero_divisors = site.host.zero_divisors()?;
        let checks = zero_divisors
            .iter()
            .filter_map(|division| DivisionCheck::bind(division, site.subject).transpose())
            .collect::<Result<_, _>>()?;
        Ok(Self { checks })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        if self.checks.is_empty() {
            let rows = site.subject.clone().filter(not(always()))?.into_plan();
            return Ok(vec![Probe { rows, says: Message(Vec::new()) }]);
        }
        self.checks.iter().map(|check| Ok(check.probe(site.subject)?)).collect()
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        for check in &self.checks {
            if !check.holds(world)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn accepts_operands(columns: &[ColumnName], row: &Row) -> bool {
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

    fn candidates(_site: &Site<'_>) -> Vec<Call> {
        vec![Self::call()]
    }

    fn query_cases() -> Vec<QueryCase> {
        let ratio = |name, value, safe| {
            let rows = [[value, Some(0)]; 2];
            let columns = ["n", "d"];
            let input = int_table("source", columns, &rows);
            let output = int_table("operands", columns, &rows);
            let plan = select_where("source", "a", &columns, always().into_expression());
            let example =
                Example::new(name, vec![input], output, Self::call(), safe).with_query(plan);
            let division = ZeroDivisorSite {
                expression: "n / d".to_owned(),
                numerator: ColumnName::new("n"),
                denominator: ColumnName::new("d"),
                null_if: None,
                reached: None,
            };
            QueryCase { example, comparison: None, zero_divisors: vec![division] }
        };
        vec![ratio("null_numerator", None, true), ratio("zero_divisor", Some(2), false)]
    }

    fn examples() -> Vec<Example> {
        let example = |name, rows: &[[Option<i128>; 1]]| {
            let subject = int_table("t", ["games"], rows);
            Example::new(name, Vec::new(), subject, Self::call(), true)
        };
        vec![example("empty", &[]), example("no_divisions", &[[Some(0)], [None], [Some(0)]])]
    }
}

#[derive(Debug)]
enum Evaluation {
    Constant,
    PerRow,
}

#[derive(Debug)]
struct DivisionCheck {
    expression: String,
    evaluation: Evaluation,
    numerator: ScalarExpression,
    denominator: ScalarExpression,
    null_if: Option<ScalarExpression>,
    reached: Option<ScalarExpression>,
}

impl DivisionCheck {
    /// The check for `division`, or `None` when constant conditions remove it from the query.
    fn bind(division: &ZeroDivisorSite, rows: &Relation<'_>) -> Result<Option<Self>, LawError> {
        use ProjectedNumber::{Constant, NullOrRow, ParameterDependent, PerRow};

        let operand = |name: &ColumnName| {
            let actual = rows.column_type(name)?;
            if !actual.is_numeric() {
                return Err(LawError::OperandType {
                    operation: "division",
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
            let column =
                |name: &Option<ColumnName>| name.as_ref().map(|name| rows.col(name)).transpose();
            return Ok(Some(Self {
                expression,
                numerator: rows.col(&division.numerator)?,
                denominator: rows.col(&division.denominator)?,
                null_if: column(&division.null_if)?,
                reached: column(&division.reached)?,
                evaluation: Evaluation::PerRow,
            }));
        }
        if let Some(name) = &division.reached {
            match rows.projected_condition(name).ok_or(HostError::MissingOperands)? {
                Planned::Kept => {}
                Planned::Removed => return Ok(None),
                Planned::Unclear => return Err(LawError::UnclearEvaluation { expression }),
            }
        }
        let constant = |value| match value {
            Constant(expr) => Ok(expr),
            ParameterDependent | NullOrRow | PerRow => {
                Err(LawError::ParameterDependentEvaluation {
                    expression: division.expression.clone(),
                })
            }
        };
        Ok(Some(Self {
            expression,
            numerator: constant(numerator)?,
            denominator: constant(denominator)?,
            null_if: guard.map(constant).transpose()?,
            reached: None,
            evaluation: Evaluation::Constant,
        }))
    }

    fn fails(&self) -> TwoValued {
        // PostgreSQL: returns NaN for numeric NaN / 0, but infinity / 0 raises division by zero.
        let nan = ScalarExpression::Literal(Literal::Numeric(Numeric::NaN));
        let evaluated = is_true(neq(self.numerator.clone(), nan));
        let zero = is_true(eq(self.denominator.clone(), int(0)));
        let unguarded = self.null_if.iter().map(|guard| not(is_true(eq(guard.clone(), int(0)))));
        let reached = self.reached.iter().map(|reached| is_true(reached.clone()));
        all(reached.chain([evaluated, zero]).chain(unguarded))
    }

    fn probe(&self, result: &Relation<'_>) -> Result<Probe, IrError> {
        // PostgreSQL: may fold a constant division during planning, even for an empty result.
        let rows = match self.evaluation {
            Evaluation::Constant => result.clone().count_rows(ColumnName::new("rows"))?,
            Evaluation::PerRow => result.clone(),
        };
        let numerator = ColumnName::new(NUMERATOR);
        let denominator = ColumnName::new(DENOMINATOR);
        let mut values = vec![
            (self.numerator.clone(), numerator.clone()),
            (self.denominator.clone(), denominator.clone()),
        ];
        if let Some(guard) = &self.null_if {
            values.push((guard.clone(), ColumnName::new(GUARD)));
        }
        let rows = rows.filter(self.fails())?.project(values)?.into_plan();
        let says = Message(vec![
            Piece::Text(format!("division by zero in {} (numerator = ", self.expression)),
            Piece::Value(numerator),
            Piece::Text(", denominator = ".to_owned()),
            Piece::Value(denominator),
            Piece::Text(")".to_owned()),
        ]);
        Ok(Probe { rows, says })
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        let parameters = world.parameters();
        if matches!(self.evaluation, Evaluation::Constant) {
            return self.safe_row(&[], &Row::default(), parameters);
        }
        let result = world.subject();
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
        if let Some(reached) = &self.reached
            && !passes(reached, columns, row, parameters)?
        {
            return Ok(true);
        }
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

    use sqlws_ir::{CaseBranch, Parameter, SqlType};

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
        site([numerator, denominator], guard, None).map(Option::unwrap)
    }

    fn site(
        [numerator, denominator]: [ScalarExpression; 2],
        guard: Option<ScalarExpression>,
        condition: Option<ScalarExpression>,
    ) -> Result<Option<DivisionCheck>, LawError> {
        let catalog = schema_catalog(&["t: a int, b int"]);
        let [n, d, g, r] = ["n", "d", "g", "r"].map(ColumnName::new);
        let null_if = guard.is_some().then(|| g.clone());
        let reached = condition.is_some().then(|| r.clone());
        let mut items = vec![(numerator, n.clone()), (denominator, d.clone())];
        items.extend(guard.map(|guard| (guard, g)));
        items.extend(condition.map(|condition| {
            let branches = vec![CaseBranch { condition, value: bool(true) }];
            (ScalarExpression::Case { branches, otherwise: Box::new(bool(false)) }, r)
        }));
        let rows = table_relation(&catalog, "t").project(items)?;
        let expression = "n / d".to_owned();
        let division =
            ZeroDivisorSite { expression, numerator: n, denominator: d, null_if, reached };
        DivisionCheck::bind(&division, &rows)
    }

    fn bool(value: bool) -> ScalarExpression {
        ScalarExpression::Literal(Literal::Bool(value))
    }

    fn verdict(
        check: &DivisionCheck,
        rows: &str,
        value: Option<CellValue>,
    ) -> Result<bool, WorldError> {
        let columns = if check.reached.is_some() { "n d r" } else { "n d" };
        let (subject, tables) = (table_instance(columns, rows), BTreeMap::new());
        let parameters = value.map(|value| ParameterValues::from([(POSITION, value)]));
        let world = World::new(&subject, &tables);
        check.holds(&parameters.as_ref().map_or(world, |values| world.with_parameters(values)))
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
    fn a_row_dependent_division_fails_only_on_rows_that_reach_it() {
        let guard = neq(column("b"), int(0));
        let check = site([column("a"), column("b")], None, Some(guard)).unwrap().unwrap();
        for (rows, expected) in [
            ("", true),
            ("7 0 false, 7 0 false", true),
            ("7 0 NULL", true),
            ("7 0 false, 7 0 true", false),
            ("NULL 0 true, 7 1 true", true),
        ] {
            assert_eq!(verdict(&check, rows, None), Ok(expected), "{rows:?}");
        }
    }

    #[test]
    fn a_constant_division_ignores_a_row_condition_but_not_a_constant_one() {
        let by_zero = |condition| site([int(1), int(0)], None, Some(condition));
        for condition in [bool(true), neq(column("b"), int(0))] {
            let check = by_zero(condition).unwrap().unwrap();
            assert_eq!(verdict(&check, "", None), Ok(false));
        }
        for condition in [bool(false), eq(column("b"), ScalarExpression::Literal(Literal::Null))] {
            assert!(by_zero(condition).unwrap().is_none());
        }
        let unclear = LawError::UnclearEvaluation { expression: "n / d".to_owned() };
        assert_eq!(by_zero(neq(input(), int(0))).err(), Some(unclear));
        assert!(site([column("a"), int(0)], None, Some(neq(input(), int(0)))).unwrap().is_some());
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
