use super::TextDomain;
use super::ranks::Ranks;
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
        let labels = decoder.synthetic_labels.labels.len();
        assert_eq!(labels, synthetic.len(), "synthetic labels after decode({id})");
    }
}

#[test]
fn text_domains_sort_literals_decode_unknown_ids_freshly_and_order_ranks_round_trip() {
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
    let words = ["", "\u{1}", "!", "a", "a\u{1}\u{1}\u{1}", "a\u{1}\u{1}\u{1}!", "a0", "é", "😀"]
        .map(str::to_owned);
    let ranks = Ranks::for_slots(&words, 29).unwrap();
    let ranked_words =
        (0..=ranks.highest).map(|i| ranks.decode(i.into(), &words).unwrap()).collect::<Vec<_>>();
    assert!(ranked_words.is_sorted_by(|a, b| a < b));
    assert!(ranked_words.iter().all(|s| !s.contains('\0')));
    for (index, word) in words.iter().enumerate() {
        assert_eq!(ranks.decode(ranks.at(index).unwrap().into(), &words).as_ref(), Some(word));
    }
    assert_eq!(ranked_words.iter().filter(|s| s.as_str() > "é" && s.as_str() < "😀").count(), 29);
    assert_eq!(ranks.at(1), Some(1));
    assert_eq!(ranks.at(4).unwrap() - ranks.at(3).unwrap(), 3);
    assert_eq!(ranks.decode(-1, &words), None);
    assert_eq!(ranks.decode(i128::from(ranks.highest) + 1, &words), None);
}
