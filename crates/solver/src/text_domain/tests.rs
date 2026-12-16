use super::{SyntheticLabels, TextDomain};
use crate::test_support::*;

fn text_eq(name: &str, value: &str) -> Expr {
    eq(col(name), lit_text(value))
}

fn project_texts(input: Plan, literals: &[&str]) -> Plan {
    let item = |(idx, literal): (usize, &&str)| (lit_text(literal), format!("c{idx}"));
    project(input, literals.iter().enumerate().map(item).collect())
}

fn build_composite_plan() -> Plan {
    let flag_or_note =
        bin(BinaryOp::Or, eq(col("flag"), lit_bool(true)), eq(col("note"), lit_null()));
    let non_text_pred = bin(BinaryOp::And, eq(col("count"), lit_int(7)), flag_or_note);
    let or_text = bin(BinaryOp::Or, text_eq("status", "zebra"), text_eq("kind", "alpha"));
    let text_pred = un(UnaryOp::Not, or_text);
    let filtered_left = filter(scan("orders"), bin(BinaryOp::And, non_text_pred, text_pred));
    let kind_not_alpha = bin(BinaryOp::Neq, col("kind"), lit_text("alpha"));
    let renamed_right = RelationalExpression::Rename {
        input: Box::new(filter(scan("customers"), text_eq("tier", "delta"))),
        alias: RelationName::new("vip"),
    };
    let on = bin(BinaryOp::And, text_eq("region", "mango"), kind_not_alpha);
    let joined = join(JoinKind::Left, filtered_left, renamed_right, on);
    let aggregated = RelationalExpression::Aggregate {
        input: Box::new(joined),
        group_by: vec![uref("status")],
        aggregates: vec![count_star("n")],
    };
    let projected = project_texts(aggregated, &["beta", "zebra"]);
    RelationalExpression::Distinct { input: Box::new(projected) }
}

type LiteralIds<'a> = &'a [(&'a str, Option<i64>)];
type Decodings<'a> = &'a [(i128, &'a str)];

/// Checks the literal ids, then decodes `sequence` twice: repeated ids must keep their names.
fn assert_decodes(domain: &TextDomain, ids: LiteralIds<'_>, sequence: Decodings<'_>) {
    for &(literal, id) in ids {
        assert_eq!(domain.id_for_literal(literal), id, "id of {literal:?}");
    }
    let mut decoder = domain.decoder();
    let mut synthetic = BTreeSet::new();
    for &(id, name) in sequence.iter().chain(sequence) {
        assert_eq!(decoder.decode(id), name, "decode({id})");
        if domain.id_for_literal(name).is_none() {
            synthetic.insert(id);
        }
        assert_eq!(decoder.extras.labels.len(), synthetic.len(), "extras after decode({id})");
    }
}

#[test]
fn text_domains_sort_and_deduplicate_literals_of_every_plan_and_decode_unknown_ids_freshly() {
    let plan = build_composite_plan();
    let domain = TextDomain::from_plans([&plan]);
    assert_eq!(domain, TextDomain::from_plans([&plan]));
    let literals = ["alpha", "beta", "delta", "mango", "zebra"];
    let mut ids: Vec<_> = (0..).zip(literals).map(|(id, literal)| (literal, Some(id))).collect();
    ids.push(("missing", None));
    let decodes: Vec<_> = (0..).zip(literals).collect();
    assert_decodes(&domain, &ids, &decodes);
    let cases: [(&[&str], LiteralIds<'_>, Decodings<'_>); 3] = [
        (
            &["beta", "alpha"],
            &[],
            &[
                (0, "alpha"),
                (1, "beta"),
                (-1, "s0"),
                (99, "s1"),
                (i128::MAX, "s2"),
                (i128::MIN, "s3"),
            ],
        ),
        (
            &["s0", "s1", "alpha"],
            &[("alpha", Some(0)), ("s0", Some(1)), ("s1", Some(2))],
            &[(0, "alpha"), (1, "s0"), (2, "s1"), (3, "s2"), (-1, "s3")],
        ),
        (&["s0", "s2"], &[], &[(10, "s1"), (11, "s3")]),
    ];
    for (literals, ids, sequence) in cases {
        let domain = TextDomain::from_plans([&project_texts(scan("items"), literals)]);
        assert_decodes(&domain, ids, sequence);
    }
    let scan_only = TextDomain::from_plans([&scan("empty")]);
    let non_text_plan = filter(scan("empty"), eq(col("id"), lit_int(42)));
    assert_eq!(scan_only, TextDomain::from_plans([&non_text_plan]));
    assert_decodes(&scan_only, &[("s0", None), ("", None)], &[(0, "s0"), (-1, "s1"), (99, "s2")]);
    let named = |value: &str| filter(scan("t"), text_eq("name", value));
    let (b, a) = (named("b"), named("a"));
    let domain = TextDomain::from_plans([&b, &a, &b]);
    assert_eq!(domain.id_for_literal("a"), Some(0));
    assert_eq!(domain.id_for_literal("b"), Some(1));
    assert_eq!(TextDomain::from_plans([]).id_for_literal("a"), None);
    let mut opaque_labels = SyntheticLabels::default();
    let first_seen = [(42, "v0"), (-7, "v1"), (i128::MAX, "v2"), (i128::MIN, "v3"), (0, "v4")];
    for (raw, label) in first_seen.into_iter().chain([(-7, "v1"), (42, "v0")]) {
        assert_eq!(opaque_labels.label(raw, 'v', |_| false), label, "{raw}");
    }
    assert_eq!(opaque_labels.labels.len(), 5);
}
