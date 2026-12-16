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
    extras: BTreeMap<i128, String>,
    next_id: u64,
}

impl TextDomain {
    #[cfg(test)]
    pub(crate) fn from_plan(plan: &RelationalExpression) -> Self {
        Self::from_plans([plan])
    }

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
        TextDecoder { domain: self, extras: BTreeMap::new(), next_id: 0 }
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
        if let Some(existing) = self.extras.get(&id) {
            return existing.clone();
        }
        let fresh = self.next_synthetic_name();
        self.extras.insert(id, fresh.clone());
        fresh
    }

    fn next_synthetic_name(&mut self) -> String {
        loop {
            let candidate = format!("s{}", self.next_id);
            self.next_id = self.next_id.saturating_add(1);
            if self.domain.id_for_literal(&candidate).is_none() {
                return candidate;
            }
        }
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
mod tests {
    use std::collections::BTreeSet;

    use sqlws_ir::{
        AggOp, AggregateExpression, BinaryOp, ColumnName, JoinKind, Literal, ProjectionItem,
        RelationName, RelationalExpression, ScalarExpression, UnaryOp,
    };

    use super::TextDomain;
    use crate::test_support::{binary, column, scan, uref};

    fn text(value: &str) -> ScalarExpression {
        ScalarExpression::Literal(Literal::Text(String::from(value)))
    }

    fn text_eq(name: &str, value: &str) -> ScalarExpression {
        binary(BinaryOp::Eq, column(name), text(value))
    }

    fn filter(input: RelationalExpression, predicate: ScalarExpression) -> RelationalExpression {
        RelationalExpression::Filter { input: Box::new(input), predicate }
    }

    fn project_texts(input: RelationalExpression, literals: &[&str]) -> RelationalExpression {
        let item = |(idx, literal): (usize, &&str)| ProjectionItem {
            expr: text(literal),
            alias: ColumnName::new(format!("c{idx}")),
        };
        let items = literals.iter().enumerate().map(item).collect();
        RelationalExpression::Project { input: Box::new(input), items }
    }

    fn build_composite_plan() -> RelationalExpression {
        let literal_eq =
            |name, literal| binary(BinaryOp::Eq, column(name), ScalarExpression::Literal(literal));
        let non_text_pred = binary(
            BinaryOp::And,
            literal_eq("count", Literal::Int(7)),
            binary(
                BinaryOp::Or,
                literal_eq("flag", Literal::Bool(true)),
                literal_eq("note", Literal::Null),
            ),
        );
        let or_text = binary(BinaryOp::Or, text_eq("status", "zebra"), text_eq("kind", "alpha"));
        let text_pred = ScalarExpression::Unary { op: UnaryOp::Not, expr: Box::new(or_text) };
        let filtered_left = filter(scan("orders"), binary(BinaryOp::And, non_text_pred, text_pred));
        let kind_not_alpha = binary(BinaryOp::Neq, column("kind"), text("alpha"));
        let renamed_right = RelationalExpression::Rename {
            input: Box::new(filter(scan("customers"), text_eq("tier", "delta"))),
            alias: RelationName::new("vip"),
        };
        let joined = RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(filtered_left),
            right: Box::new(renamed_right),
            on: binary(BinaryOp::And, text_eq("region", "mango"), kind_not_alpha),
        };
        let count_all =
            AggregateExpression { op: AggOp::count_star(), alias: ColumnName::new("n") };
        let aggregated = RelationalExpression::Aggregate {
            input: Box::new(joined),
            group_by: vec![uref("status")],
            aggregates: vec![count_all],
        };
        RelationalExpression::Distinct {
            input: Box::new(project_texts(aggregated, &["beta", "zebra"])),
        }
    }

    type LiteralIds<'a> = &'a [(&'a str, Option<i64>)];
    type Decodings<'a> = &'a [(i128, &'a str)];

    fn assert_decodes(domain: &TextDomain, ids: LiteralIds<'_>, sequence: Decodings<'_>) {
        for &(literal, id) in ids {
            assert_eq!(domain.id_for_literal(literal), id, "id of {literal:?}");
        }
        let mut decoder = domain.decoder();
        let mut synthetic = BTreeSet::new();
        for &(id, name) in sequence {
            assert_eq!(decoder.decode(id), name, "decode({id})");
            if domain.id_for_literal(name).is_none() {
                synthetic.insert(id);
            }
            assert_eq!(decoder.extras.len(), synthetic.len(), "extras after decode({id})");
        }
    }

    #[test]
    fn assigns_deterministic_sorted_ids_across_all_plan_nodes_and_round_trips() {
        let plan = build_composite_plan();
        let domain = TextDomain::from_plan(&plan);
        assert_eq!(domain, TextDomain::from_plan(&plan));
        let literals = ["alpha", "beta", "delta", "mango", "zebra"];
        let mut ids: Vec<_> =
            (0..).zip(literals).map(|(id, literal)| (literal, Some(id))).collect();
        ids.push(("missing", None));
        let decodes: Vec<_> = (0..).zip(literals).collect();
        assert_decodes(&domain, &ids, &decodes);
    }

    const MAX: i128 = i128::MAX;
    const MIN: i128 = i128::MIN;

    #[test]
    fn decodes_unknown_ids_stably_to_fresh_names_that_avoid_every_literal() {
        let cases: [(&[&str], LiteralIds<'_>, Decodings<'_>); 3] = [
            (
                &["beta", "alpha"],
                &[],
                &[
                    (0, "alpha"),
                    (1, "beta"),
                    (-1, "s0"),
                    (99, "s1"),
                    (MAX, "s2"),
                    (MIN, "s3"),
                    (MAX, "s2"),
                    (-1, "s0"),
                    (99, "s1"),
                    (MIN, "s3"),
                ],
            ),
            (
                &["s0", "s1", "alpha"],
                &[("alpha", Some(0)), ("s0", Some(1)), ("s1", Some(2))],
                &[(0, "alpha"), (1, "s0"), (2, "s1"), (3, "s2"), (-1, "s3"), (3, "s2"), (-1, "s3")],
            ),
            (&["s0", "s2"], &[], &[(10, "s1"), (11, "s3"), (10, "s1"), (11, "s3")]),
        ];
        for (literals, ids, sequence) in cases {
            let domain = TextDomain::from_plan(&project_texts(scan("items"), literals));
            assert_decodes(&domain, ids, sequence);
        }
    }

    #[test]
    fn empty_plan_has_no_literals_and_allocates_from_s0() {
        let scan_only = TextDomain::from_plan(&scan("empty"));
        let int_lit = ScalarExpression::Literal(Literal::Int(42));
        let non_text_plan = filter(scan("empty"), binary(BinaryOp::Eq, column("id"), int_lit));
        assert_eq!(scan_only, TextDomain::from_plan(&non_text_plan));
        let ids = [("s0", None), ("", None)];
        assert_decodes(&scan_only, &ids, &[(0, "s0"), (0, "s0"), (-1, "s1"), (99, "s2")]);
    }

    #[test]
    fn from_plans_collects_literals_of_every_plan_sorted_and_deduplicated() {
        let named = |value: &str| filter(scan("t"), text_eq("name", value));
        let (b, a) = (named("b"), named("a"));
        let domain = TextDomain::from_plans([&b, &a, &b]);
        assert_eq!(domain.id_for_literal("a"), Some(0));
        assert_eq!(domain.id_for_literal("b"), Some(1));
        assert_eq!(TextDomain::from_plans([&a]), TextDomain::from_plan(&a));
        let none: [&RelationalExpression; 0] = [];
        assert_eq!(TextDomain::from_plans(none).id_for_literal("a"), None);
    }
}
