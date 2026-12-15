use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{
    AggOp, BinaryOp, Catalog, Literal, RelationalExpression, ScalarExpression, VerificationBound,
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
    match plan {
        RelationalExpression::Scan { .. } => {}
        RelationalExpression::Filter { input, predicate } => {
            collect_plan_literals(input, out);
            collect_expr_literals(predicate, out);
        }
        RelationalExpression::Project { input, items } => {
            collect_plan_literals(input, out);
            for item in items {
                collect_expr_literals(&item.expr, out);
            }
        }
        RelationalExpression::Limit { input, limit } => {
            out.ordered = true;
            collect_plan_literals(input, out);
            for key in &limit.keys {
                collect_expr_literals(&key.expr, out);
            }
        }
        RelationalExpression::Join { left, right, on, .. } => {
            collect_plan_literals(left, out);
            collect_plan_literals(right, out);
            collect_expr_literals(on, out);
        }
        RelationalExpression::Aggregate { input, aggregates, .. } => {
            out.ordered |=
                aggregates.iter().any(|agg| matches!(agg.op, AggOp::Min(_) | AggOp::Max(_)));
            collect_plan_literals(input, out);
        }
        RelationalExpression::Distinct { input } | RelationalExpression::Rename { input, .. } => {
            collect_plan_literals(input, out);
        }
    }
}

fn collect_expr_literals(scalar: &ScalarExpression, out: &mut Vocabulary) {
    match scalar {
        ScalarExpression::Literal(Literal::Text(text)) => {
            out.words.insert(text.clone());
        }
        ScalarExpression::Column(_)
        | ScalarExpression::Literal(
            Literal::Null
            | Literal::TypedNull(_)
            | Literal::Int(_)
            | Literal::Bool(_)
            | Literal::Date(_)
            | Literal::Timestamp(_)
            | Literal::TimestampTz(_)
            | Literal::Numeric(_),
        ) => {}
        ScalarExpression::Unary { expr, .. } => collect_expr_literals(expr, out),
        ScalarExpression::Binary { op, left, right } => {
            out.ordered |= *op == BinaryOp::TextBefore;
            if op.pattern_case().is_some()
                && let ScalarExpression::Literal(Literal::Text(pattern)) = right.as_ref()
            {
                out.patterns.insert((*op, pattern.clone()));
            }
            collect_expr_literals(left, out);
            collect_expr_literals(right, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{
        AggOp, AggregateExpression, BinaryOp, ColumnName, ColumnRef, JoinKind, Literal,
        ProjectionItem, RelationName, RelationalExpression, ScalarExpression, TableName, UnaryOp,
    };

    use super::TextDomain;

    fn scan(table: &str) -> RelationalExpression {
        RelationalExpression::Scan { table: TableName::public(table), alias: None }
    }

    fn col(name: &str) -> ScalarExpression {
        ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new(name)))
    }

    fn text(value: &str) -> ScalarExpression {
        ScalarExpression::Literal(Literal::Text(String::from(value)))
    }

    fn binary(op: BinaryOp, left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
        ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
    }

    fn build_composite_plan() -> RelationalExpression {
        let non_text_pred = binary(
            BinaryOp::And,
            binary(BinaryOp::Eq, col("count"), ScalarExpression::Literal(Literal::Int(7))),
            binary(
                BinaryOp::Or,
                binary(BinaryOp::Eq, col("flag"), ScalarExpression::Literal(Literal::Bool(true))),
                binary(BinaryOp::Eq, col("note"), ScalarExpression::Literal(Literal::Null)),
            ),
        );
        let or_text = binary(
            BinaryOp::Or,
            binary(BinaryOp::Eq, col("status"), text("zebra")),
            binary(BinaryOp::Eq, col("kind"), text("alpha")),
        );
        let text_pred = ScalarExpression::Unary { op: UnaryOp::Not, expr: Box::new(or_text) };
        let filtered_left = RelationalExpression::Filter {
            input: Box::new(scan("orders")),
            predicate: binary(BinaryOp::And, non_text_pred, text_pred),
        };
        let join_on = binary(
            BinaryOp::And,
            binary(BinaryOp::Eq, col("region"), text("mango")),
            binary(BinaryOp::Neq, col("kind"), text("alpha")),
        );
        let filtered_right = RelationalExpression::Filter {
            input: Box::new(scan("customers")),
            predicate: binary(BinaryOp::Eq, col("tier"), text("delta")),
        };
        let renamed_right = RelationalExpression::Rename {
            input: Box::new(filtered_right),
            alias: RelationName::new("vip"),
        };
        let joined = RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(filtered_left),
            right: Box::new(renamed_right),
            on: join_on,
        };
        let count_all = AggregateExpression { op: AggOp::CountStar, alias: ColumnName::new("n") };
        let aggregated = RelationalExpression::Aggregate {
            input: Box::new(joined),
            group_by: vec![ColumnRef::unqualified(ColumnName::new("status"))],
            aggregates: vec![count_all],
        };
        let projected = RelationalExpression::Project {
            input: Box::new(aggregated),
            items: vec![
                ProjectionItem { expr: text("beta"), alias: ColumnName::new("tag") },
                ProjectionItem { expr: text("zebra"), alias: ColumnName::new("dup") },
            ],
        };
        RelationalExpression::Distinct { input: Box::new(projected) }
    }

    #[test]
    fn assigns_deterministic_sorted_ids_across_all_plan_nodes_and_round_trips() {
        let plan = build_composite_plan();
        let domain = TextDomain::from_plan(&plan);
        assert_eq!(domain, TextDomain::from_plan(&plan));

        let expected = [("alpha", 0_i64), ("beta", 1), ("delta", 2), ("mango", 3), ("zebra", 4)];
        let mut decoder = domain.decoder();
        for (literal, expected_id) in expected {
            assert_eq!(domain.id_for_literal(literal), Some(expected_id));
            assert_eq!(decoder.decode(i128::from(expected_id)), literal);
        }
        assert_eq!(domain.id_for_literal("missing"), None);
        assert!(decoder.extras.is_empty());
    }

    #[test]
    fn decodes_out_of_range_and_negative_ids_stably() {
        let plan = RelationalExpression::Project {
            input: Box::new(scan("items")),
            items: vec![
                ProjectionItem { expr: text("beta"), alias: ColumnName::new("a") },
                ProjectionItem { expr: text("alpha"), alias: ColumnName::new("b") },
            ],
        };
        let domain = TextDomain::from_plan(&plan);
        let mut decoder = domain.decoder();

        assert_eq!(decoder.decode(0), "alpha");
        assert_eq!(decoder.decode(1), "beta");
        assert!(decoder.extras.is_empty());

        assert_eq!(decoder.decode(-1), "s0");
        assert_eq!(decoder.decode(99), "s1");
        assert_eq!(decoder.decode(i128::MAX), "s2");
        assert_eq!(decoder.decode(i128::MIN), "s3");

        assert_eq!(decoder.decode(i128::MAX), "s2");
        assert_eq!(decoder.decode(-1), "s0");
        assert_eq!(decoder.decode(99), "s1");
        assert_eq!(decoder.decode(i128::MIN), "s3");
        assert_eq!(decoder.extras.len(), 4);
    }

    #[test]
    fn avoids_collisions_when_query_contains_synthetic_names() {
        let plan = RelationalExpression::Project {
            input: Box::new(scan("items")),
            items: vec![
                ProjectionItem { expr: text("s0"), alias: ColumnName::new("a") },
                ProjectionItem { expr: text("s1"), alias: ColumnName::new("b") },
                ProjectionItem { expr: text("alpha"), alias: ColumnName::new("c") },
            ],
        };
        let domain = TextDomain::from_plan(&plan);
        let mut decoder = domain.decoder();

        assert_eq!(domain.id_for_literal("alpha"), Some(0));
        assert_eq!(domain.id_for_literal("s0"), Some(1));
        assert_eq!(domain.id_for_literal("s1"), Some(2));

        assert_eq!(decoder.decode(0), "alpha");
        assert_eq!(decoder.decode(1), "s0");
        assert_eq!(decoder.decode(2), "s1");
        assert_eq!(decoder.decode(3), "s2");
        assert_eq!(decoder.decode(-1), "s3");
        assert_eq!(decoder.decode(3), "s2");
        assert_eq!(decoder.decode(-1), "s3");
    }

    #[test]
    fn avoids_collisions_with_non_contiguous_synthetic_names() {
        let plan = RelationalExpression::Project {
            input: Box::new(scan("items")),
            items: vec![
                ProjectionItem { expr: text("s0"), alias: ColumnName::new("a") },
                ProjectionItem { expr: text("s2"), alias: ColumnName::new("b") },
            ],
        };
        let domain = TextDomain::from_plan(&plan);
        let mut decoder = domain.decoder();

        assert_eq!(decoder.decode(10), "s1");
        assert_eq!(decoder.decode(11), "s3");
        assert_eq!(decoder.decode(10), "s1");
        assert_eq!(decoder.decode(11), "s3");
    }

    #[test]
    fn empty_plan_has_no_literals_and_allocates_from_s0() {
        let scan_only = TextDomain::from_plan(&scan("empty"));
        let int_lit = ScalarExpression::Literal(Literal::Int(42));
        let non_text_plan = RelationalExpression::Filter {
            input: Box::new(scan("empty")),
            predicate: binary(BinaryOp::Eq, col("id"), int_lit),
        };
        let non_text_domain = TextDomain::from_plan(&non_text_plan);
        assert_eq!(scan_only, non_text_domain);
        assert_eq!(scan_only.id_for_literal("s0"), None);
        assert_eq!(scan_only.id_for_literal(""), None);

        let mut decoder = scan_only.decoder();
        assert_eq!(decoder.decode(0), "s0");
        assert_eq!(decoder.decode(0), "s0");
        assert_eq!(decoder.decode(-1), "s1");
        assert_eq!(decoder.decode(99), "s2");
    }

    #[test]
    fn from_plans_collects_literals_of_every_plan_sorted_and_deduplicated() {
        let named = |value: &str| RelationalExpression::Filter {
            input: Box::new(scan("t")),
            predicate: binary(BinaryOp::Eq, col("name"), text(value)),
        };
        let (b, a) = (named("b"), named("a"));
        let domain = TextDomain::from_plans([&b, &a, &b]);
        assert_eq!(domain.id_for_literal("a"), Some(0));
        assert_eq!(domain.id_for_literal("b"), Some(1));
        assert_eq!(TextDomain::from_plans([&a]), TextDomain::from_plan(&a));
        let none: [&RelationalExpression; 0] = [];
        assert_eq!(TextDomain::from_plans(none).id_for_literal("a"), None);
    }
}
