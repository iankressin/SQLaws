use super::TextDomain;
use super::ranks::Ranks;
use crate::test_support::*;

fn text_eq(name: &str, value: &str) -> Expr {
    eq(ucol(name), text_lit(value))
}

fn project_texts(input: Plan, literals: &[&str]) -> Plan {
    let aliases: Vec<String> = (0..literals.len()).map(|idx| format!("c{idx}")).collect();
    let items = literals.iter().zip(&aliases).map(|(text, alias)| (text_lit(text), alias.as_str()));
    project(input, items.collect())
}

fn build_composite_plan() -> Plan {
    let flag_or_note = or(eq(ucol("flag"), bool_lit(true)), eq(ucol("note"), null_lit()));
    let non_text_pred = and(eq(ucol("count"), int_lit(7)), flag_or_note);
    let or_text = or(text_eq("status", "zebra"), text_eq("kind", "alpha"));
    let text_pred = unary(UnaryOp::Not, or_text);
    let filtered_left = filter(scan("orders"), and(non_text_pred, text_pred));
    let kind_not_alpha = neq(ucol("kind"), text_lit("alpha"));
    let renamed_right = rename(filter(scan("customers"), text_eq("tier", "delta")), "vip");
    let on = and(text_eq("region", "mango"), kind_not_alpha);
    let joined = join(JoinKind::Left, filtered_left, renamed_right, on);
    let aggregated = aggregate(joined, vec![uref("status")], vec![agg_count_star("n")]);
    distinct(project_texts(aggregated, &["beta", "zebra"]))
}

type LiteralIds<'a> = &'a [(&'a str, Option<i64>)];
type Decodings<'a> = &'a [(i128, &'a str)];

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
    assert_eq!(TextDomain::from_plans([]).id_for_literal("a"), None);
    let non_text_plan = filter(scan("empty"), eq(ucol("id"), int_lit(42)));
    assert_eq!(scan_only, TextDomain::from_plans([&non_text_plan]));
    assert_decodes(&scan_only, &[("s0", None), ("", None)], &[(0, "s0"), (-1, "s1"), (99, "s2")]);
    let named = |value: &str| filter(scan("t"), text_eq("name", value));
    let (b, a) = (named("b"), named("a"));
    let domain = TextDomain::from_plans([&b, &a, &b]);
    assert_eq!(domain.id_for_literal("a"), Some(0));
    assert_eq!(domain.id_for_literal("b"), Some(1));
}

#[test]
fn text_order_round_trips_anchors_and_distinct_intermediate_values() {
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

#[test]
fn text_domains_collect_literals_and_patterns_from_every_part_of_a_case() {
    let branches = [
        (text_eq("kind", "in condition"), text_lit("in value")),
        (bin(BinaryOp::Like, ucol("kind"), text_lit("a%")), ucol("kind")),
    ];
    let picked = case_when(branches, text_lit("in else"));
    let domain = TextDomain::from_plans([&project(scan("t"), vec![(picked, "picked")])]);
    for literal in ["in condition", "in value", "in else"] {
        assert!(domain.id_for_literal(literal).is_some(), "{literal}");
    }
    let pattern = domain.id_for_literal("a%").expect("the pattern has an ID");
    assert!(domain.matching(BinaryOp::Like, pattern).is_ok());
}
