use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{
    BinaryOp, Catalog, Literal, RelationalExpression, ScalarExpression, VerificationBound,
};

use crate::error::{Result, SolverError};

mod automaton;
mod pool;
mod ranks;
use pool::PatternRanks;
use ranks::Ranks;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TextDomain {
    literals: Vec<String>,
    encoding: Encoding,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Encoding {
    Equality,
    Ordered(Ranks),
    Patterns(PatternRanks),
}

#[derive(Default)]
struct Vocabulary {
    words: BTreeSet<String>,
    ordered: bool,
    patterns: BTreeSet<(BinaryOp, String)>,
}

#[derive(Debug)]
pub(crate) struct TextDecoder<'a> {
    domain: &'a TextDomain,
    extras: SyntheticLabels,
}

/// Labels each new id with the next of `{prefix}0`, `{prefix}1`, ... that is not taken, and
/// repeats the label of an id seen before.
#[derive(Debug, Default)]
pub(crate) struct SyntheticLabels {
    labels: BTreeMap<i128, String>,
    next_id: u64,
}

impl SyntheticLabels {
    pub(crate) fn label(&mut self, id: i128, prefix: char, taken: impl Fn(&str) -> bool) -> String {
        let next_id = &mut self.next_id;
        let mint = || loop {
            let candidate = format!("{prefix}{next_id}");
            *next_id = next_id.saturating_add(1);
            if !taken(&candidate) {
                return candidate;
            }
        };
        self.labels.entry(id).or_insert_with(mint).clone()
    }
}

impl TextDomain {
    #[cfg(test)]
    pub(crate) fn from_plans<'a>(
        plans: impl IntoIterator<Item = &'a RelationalExpression>,
    ) -> Self {
        Self::bounded(plans, &Catalog::default(), VerificationBound::MIN).unwrap()
    }

    pub(crate) fn bounded<'a>(
        plans: impl IntoIterator<Item = &'a RelationalExpression>,
        catalog: &Catalog,
        bound: VerificationBound,
    ) -> Result<Self> {
        let mut collected = Vocabulary::default();
        for plan in plans {
            collect_plan_literals(plan, &mut collected);
        }
        if !collected.patterns.is_empty() {
            let slots = ranks::text_slots(catalog, bound)?;
            let (literals, ranks) =
                PatternRanks::build(&collected.words, &collected.patterns, slots)?;
            return Ok(Self { literals, encoding: Encoding::Patterns(ranks) });
        }
        if collected.ordered {
            collected.words.insert(String::new());
        }
        let literals = collected.words.into_iter().collect::<Vec<_>>();
        let encoding = if collected.ordered {
            Encoding::Ordered(Ranks::for_slots(&literals, ranks::text_slots(catalog, bound)?)?)
        } else {
            Encoding::Equality
        };
        Ok(Self { literals, encoding })
    }

    pub(crate) fn highest_rank(&self) -> Option<i64> {
        match &self.encoding {
            Encoding::Equality => None,
            Encoding::Ordered(ranks) => Some(ranks.highest),
            Encoding::Patterns(patterns) => Some(patterns.highest),
        }
    }

    pub(crate) fn matching(&self, op: BinaryOp, id: i64) -> Result<&[(i64, i64)]> {
        let Encoding::Patterns(patterns) = &self.encoding else {
            return Err(SolverError::invariant("pattern outside a text pattern domain"));
        };
        patterns.matching(op, id).ok_or_else(|| SolverError::invariant("unregistered text pattern"))
    }

    pub(crate) fn id_for_literal(&self, text: &str) -> Option<i64> {
        let idx = self.literals.binary_search_by(|literal| literal.as_str().cmp(text)).ok()?;
        match &self.encoding {
            Encoding::Ordered(ranks) => ranks.at(idx),
            Encoding::Equality | Encoding::Patterns(_) => i64::try_from(idx).ok(),
        }
    }

    pub(crate) fn decoder(&self) -> TextDecoder<'_> {
        TextDecoder { domain: self, extras: SyntheticLabels::default() }
    }
}

impl TextDecoder<'_> {
    pub(crate) fn decode(&mut self, id: i128) -> String {
        let decoded = match &self.domain.encoding {
            Encoding::Ordered(ranks) => ranks.decode(id, &self.domain.literals),
            Encoding::Equality | Encoding::Patterns(_) => {
                usize::try_from(id).ok().and_then(|idx| self.domain.literals.get(idx)).cloned()
            }
        };
        if let Some(known) = decoded {
            return known;
        }
        let literal = |name: &str| self.domain.id_for_literal(name).is_some();
        self.extras.label(id, 's', literal)
    }
}

fn collect_plan_literals(plan: &RelationalExpression, out: &mut Vocabulary) {
    out.ordered |= plan.nodes().into_iter().any(needs_text_order);
    for scalar in plan.scalar_nodes() {
        collect_scalar_literal(scalar, out);
    }
}

fn needs_text_order(node: &RelationalExpression) -> bool {
    match node {
        RelationalExpression::Limit { .. } => true,
        RelationalExpression::Aggregate { aggregates, .. } => {
            aggregates.iter().any(|agg| agg.op.func.orders_values())
        }
        RelationalExpression::Scan { .. }
        | RelationalExpression::Filter { .. }
        | RelationalExpression::Project { .. }
        | RelationalExpression::Join { .. }
        | RelationalExpression::Distinct { .. }
        | RelationalExpression::Rename { .. } => false,
    }
}

fn collect_scalar_literal(scalar: &ScalarExpression, out: &mut Vocabulary) {
    if let ScalarExpression::Literal(Literal::Text(text)) = scalar {
        out.words.insert(text.clone());
    }
    let ScalarExpression::Binary { op, right, .. } = scalar else {
        return;
    };
    out.ordered |= *op == BinaryOp::TextBefore;
    if op.pattern_case().is_some()
        && let ScalarExpression::Literal(Literal::Text(pattern)) = right.as_ref()
    {
        out.patterns.insert((*op, pattern.clone()));
    }
}

#[cfg(test)]
mod tests;
