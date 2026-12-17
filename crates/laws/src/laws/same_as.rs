use sqlws_ir::{Prerequisite, Probe, SqlType, TableName};

use crate::call::{Args, Call, Value};
use crate::example::{Example, int_table};
use crate::law::{Law, LawDoc, LawError};
use crate::params::{Param, Params, SubjectFields};
use crate::relation::Relation;
use crate::shared::bag;
use crate::shared::world::{World, WorldError};
use crate::site::Site;

#[derive(Debug)]
pub(crate) struct SameAs {
    path: String,
    table: Option<TableName>,
}

impl Law for SameAs {
    const DOC: LawDoc = LawDoc {
        name: "same_as",
        meaning: "Compares rows and copy counts with a reference query on the same inputs. Matches NULLs by position and ignores labels and display order. A tie that changes either result is inconclusive.",
    };

    const PARAMS: Params = Params {
        positional: &[Param::Reference("reference")],
        options: &[],
        subject: SubjectFields::TABLE,
    };

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let path = args.reference("reference")?;
        let reference = site.host.reference(&path)?;
        compatible(site.subject, &reference)?;
        Ok(Self { path, table: reference.table().cloned() })
    }

    fn prerequisite(&self, site: &Site<'_>) -> Result<Option<Prerequisite>, LawError> {
        let reference = site.host.reference(&self.path)?;
        let mut probes = bag::alternatives(site.subject)?;
        probes.extend(bag::alternatives(&reference)?);
        Ok((!probes.is_empty()).then(|| Prerequisite {
            reason:
                "a LIMIT tie can change the query or reference result. Add a tiebreaker to ORDER BY"
                    .to_owned(),
            probes,
        }))
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        let reference = site.host.reference(&self.path)?;
        Ok(bag::differences(site.subject, &reference, ["query", "reference"])?)
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        let reference = match &self.table {
            Some(name) => world.table(name)?,
            None => world.comparison()?,
        };
        Ok(bag::equal(world.subject(), reference))
    }

    fn candidates(site: &Site<'_>) -> Vec<Call> {
        site.host
            .reference_names()
            .into_iter()
            .filter(|path| {
                site.host
                    .reference(path)
                    .is_ok_and(|reference| compatible(site.subject, &reference).is_ok())
            })
            .map(call)
            .collect()
    }

    fn examples() -> Vec<Example> {
        let value = [Some(1)];
        let null = [None];
        vec![
            example("empty", &[], &[], true),
            example("duplicates_in_any_order", &[value, null, null], &[null, value, null], true),
            example("missing_copy", &[null], &[null, null], false),
            example("changed_value", &[null, value], &[value, value], false),
            example("only_in_query", &[value], &[], false),
        ]
    }
}

fn call(path: String) -> Call {
    SameAs::call().with("reference", Value::Reference(path))
}

fn example(
    name: &'static str,
    query: &[[Option<i128>; 1]],
    reference: &[[Option<i128>; 1]],
    holds: bool,
) -> Example {
    let input = int_table("prior", ["original"], reference);
    let subject = int_table("t", ["id"], query);
    Example::new(name, vec![input], subject, call("prior.sql".to_owned()), holds)
}

fn compatible(query: &Relation<'_>, reference: &Relation<'_>) -> Result<(), LawError> {
    let left = &query.columns().columns;
    let right = &reference.columns().columns;
    if left.len() != right.len() {
        return Err(LawError::ReferenceWidth { query: left.len(), reference: right.len() });
    }
    for (index, (a, b)) in left.iter().zip(right).enumerate() {
        let (query, reference) = (a.ty.sql, b.ty.sql);
        if query == reference && query != SqlType::Opaque
            || query.is_numeric() && reference.is_numeric()
        {
            continue;
        }
        return Err(LawError::ReferenceType { position: index + 1, query, reference });
    }
    Ok(())
}
