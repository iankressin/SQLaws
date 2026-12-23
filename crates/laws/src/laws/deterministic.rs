use sqlws_ir::{Message, Prerequisite, Probe};

use crate::call::{Args, Call};
use crate::division::Raising;
use crate::example::{Example, QueryCase, int_table};
use crate::law::{Law, LawDoc, LawError};
use crate::params::{Params, SubjectFields};
use crate::shared::bag;
use crate::shared::logic::{always, not};
use crate::shared::world::{World, WorldError};
use crate::site::Site;

#[derive(Debug)]
pub(crate) enum Deterministic {
    SingleBag,
    CompareChoices,
}

impl Law for Deterministic {
    const DOC: LawDoc = LawDoc {
        name: "deterministic",
        meaning: "Checks that every legal choice at a LIMIT cutoff produces the same visible rows and copy counts. Ignores display order.",
    };

    const PARAMS: Params = Params { positional: &[], options: &[], subject: SubjectFields::TABLE };

    fn bind(_args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        Ok(if bag::needs_comparison(site.subject) { Self::CompareChoices } else { Self::SingleBag })
    }

    fn prerequisite(&self, site: &Site<'_>) -> Result<Option<Prerequisite>, LawError> {
        let probes = Raising::of_query(site)?.ties()?;
        Ok((!probes.is_empty()).then(|| Prerequisite {
            reason: "a LIMIT tie can decide whether a division by zero occurs. Add a tiebreaker to ORDER BY"
                .to_owned(),
            probes,
        }))
    }

    fn reads_every_column(&self) -> bool {
        matches!(self, Self::CompareChoices)
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        match self {
            Self::CompareChoices => Ok(bag::alternatives(site.subject)?),
            Self::SingleBag => {
                let rows = site.subject.clone().filter(not(always()))?.into_plan();
                Ok(vec![Probe { rows, says: Message(Vec::new()) }])
            }
        }
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        match self {
            Self::SingleBag => Ok(true),
            Self::CompareChoices => Ok(bag::equal(world.subject(), world.comparison()?)),
        }
    }

    fn candidates(_site: &Site<'_>) -> Vec<Call> {
        vec![Self::call()]
    }

    fn query_cases() -> Vec<QueryCase> {
        let tied = |name, other, stable| {
            let input = int_table("scores", ["rank", "id"], &[[Some(1), None], [Some(1), other]]);
            let first = int_table("visible", ["id"], &[[None]]);
            let second = int_table("visible", ["id"], &[[other]]);
            let example = Example::new(name, vec![input], first, Self::call(), stable)
                .first_by("scores", "rank", "id");
            QueryCase { example, comparison: Some(second.instance()), zero_divisors: Vec::new() }
        };
        vec![tied("equal_winners", None, true), tied("different_winners", Some(2), false)]
    }

    fn examples() -> Vec<Example> {
        let example = |name, rows: &[[Option<i128>; 1]]| {
            let subject = int_table("t", ["score"], rows);
            Example::new(name, Vec::new(), subject, Self::call(), true)
        };
        vec![example("empty", &[]), example("repeated_scores", &[[None], [Some(7)], [Some(7)]])]
    }
}
