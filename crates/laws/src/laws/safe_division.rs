use sqlws_ir::{ColumnName, Message, Probe, Row, ZeroDivisorSite};

use crate::call::{Args, Call};
use crate::division::{DivisionCheck, operands_raise};
use crate::example::{Example, QueryCase, int_table, select_where};
use crate::law::{Evidence, Law, LawDoc, LawError};
use crate::params::{Params, SubjectFields};
use crate::shared::logic::{always, not};
use crate::shared::world::{World, WorldError};
use crate::site::Site;

#[derive(Debug)]
pub(crate) struct SafeDivision {
    checks: Vec<DivisionCheck>,
}

impl Law for SafeDivision {
    const EVIDENCE: Evidence = Evidence::Operands { key: "division", title: "Division operands" };

    const DOC: LawDoc = LawDoc {
        name: "safe_division",
        meaning: "Checks that no evaluated `/` or `%` can raise a division-by-zero error. A NULL operand skips the division. Checks a CTE's divisions if the query reads the CTE. Does not check overflow or the value of a quotient.",
    };

    const PARAMS: Params = Params { positional: &[], options: &[], subject: SubjectFields::TABLE };

    fn bind(_args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let zero_divisors = site.host.zero_divisors()?;
        let checks = zero_divisors
            .iter()
            .map(|division| {
                DivisionCheck::bind(division, &site.subject.beside(division.rows.clone())?)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { checks })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        if self.checks.is_empty() {
            let rows = site.subject.clone().filter(not(always()))?.into_plan();
            return Ok(vec![Probe { rows, says: Message(Vec::new()) }]);
        }
        let zero_divisors = site.host.zero_divisors()?;
        self.checks
            .iter()
            .zip(zero_divisors)
            .map(|(check, division)| Ok(check.probe(&site.subject.beside(division.rows.clone())?)?))
            .collect()
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        for (index, check) in self.checks.iter().enumerate() {
            if !check.holds(world, index)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn accepts_operands(columns: &[ColumnName], row: &Row) -> bool {
        operands_raise(columns, row)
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
            let example = Example::new(name, vec![input], output, Self::call(), safe)
                .with_query(plan.clone());
            let division = ZeroDivisorSite {
                expression: "n / d".to_owned(),
                rows: plan.clone(),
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
