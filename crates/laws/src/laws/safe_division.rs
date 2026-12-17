use sqlws_ir::{
    CellValue, ColumnName, IrError, Literal, Message, Numeric, Piece, Probe, Row, ScalarExpression,
    TableInstance, ZeroDivisorSite,
};

use crate::call::{Args, Call};
use crate::example::{Example, QueryCase, int_table, select_where};
use crate::host::HostError;
use crate::law::{Evidence, Law, LawDoc, LawError};
use crate::params::{Params, SubjectFields};
use crate::relation::{ProjectedNumber, Relation};
use crate::shared::eval::evaluate;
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
            .map(|division| DivisionCheck::bind(division, site.subject))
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
            if !check.holds(world.subject())? {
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
}

impl DivisionCheck {
    fn bind(division: &ZeroDivisorSite, rows: &Relation<'_>) -> Result<Self, LawError> {
        let names = [&division.numerator, &division.denominator];
        for name in names.into_iter().chain(&division.null_if) {
            let actual = rows.column_type(name)?;
            if !actual.is_numeric() {
                return Err(LawError::OperandType {
                    operation: "division",
                    expression: division.expression.clone(),
                    actual,
                });
            }
        }
        let constant = |name: &ColumnName| match rows.projected_number(name) {
            Some(ProjectedNumber::Constant(value)) => Ok(Some(value)),
            Some(ProjectedNumber::PerRow) => Ok(None),
            None => Err(HostError::MissingOperands),
        };
        let numerator = constant(&division.numerator)?;
        let denominator = constant(&division.denominator)?;
        let guard = division.null_if.as_ref().map(constant).transpose()?;
        if let (Some(numerator), Some(denominator)) = (numerator, denominator)
            && !matches!(guard, Some(None))
        {
            return Ok(DivisionCheck {
                expression: division.expression.clone(),
                numerator,
                denominator,
                null_if: guard.flatten(),
                evaluation: Evaluation::Constant,
            });
        }
        Ok(DivisionCheck {
            expression: division.expression.clone(),
            numerator: rows.col(&division.numerator)?,
            denominator: rows.col(&division.denominator)?,
            null_if: division.null_if.as_ref().map(|name| rows.col(name)).transpose()?,
            evaluation: Evaluation::PerRow,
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

    fn holds(&self, result: &TableInstance) -> Result<bool, WorldError> {
        if matches!(self.evaluation, Evaluation::Constant) {
            return self.safe_row(&[], &Row::default());
        }
        for row in &result.rows {
            if !self.safe_row(&result.columns, row)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn safe_row(&self, columns: &[ColumnName], row: &Row) -> Result<bool, WorldError> {
        let value = |expr| evaluate(expr, columns, row);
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
