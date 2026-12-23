use crate::support::prelude::*;

fn deterministic() -> Call {
    Call::new(LawName::new("deterministic"))
}

fn players(data: &str) -> Db {
    db(&[("players", "score int, value int", data)])
}

fn top(id: LimitId, count: u64, order: &[&str]) -> RelationalExpression {
    top_per(&[], id, count, order)
}

fn top_per(partition: &[&str], id: LimitId, count: u64, order: &[&str]) -> RelationalExpression {
    let keys = order
        .iter()
        .map(|name| OrderKey {
            expr: ucol(name),
            direction: SortDirection::Desc,
            nulls: NullPlacement::Last,
        })
        .collect();
    let partition = partition.iter().map(|name| ucol(name)).collect();
    let limit = OrderedLimit { id, partition, count, keys };
    RelationalExpression::Limit { input: Box::new(scan("players", None)), limit }
}

fn prefixes(remaining: &[(Option<i128>, Row)], count: u64) -> Vec<Vec<Row>> {
    if count == 0 || remaining.is_empty() {
        return vec![Vec::new()];
    }
    let best = remaining.iter().map(|(score, _)| *score).max().unwrap();
    let mut choices = Vec::new();
    for (index, (score, winner)) in remaining.iter().enumerate() {
        if *score != best {
            continue;
        }
        let mut rest = remaining.to_vec();
        rest.remove(index);
        for mut suffix in prefixes(&rest, count - 1) {
            suffix.insert(0, winner.clone());
            choices.push(suffix);
        }
    }
    choices
}

fn legal_outputs(data: &Db, column: &str, count: u64) -> Vec<TableInstance> {
    let input = &data.tables[&TableName::public("players")];
    let choices = prefixes(&ranked(input, 0..input.rows.len(), column), count);
    choices.into_iter().map(|rows| table_rows(&[column], rows)).collect()
}

fn legal_outputs_per_team(data: &Db, column: &str, count: u64) -> Vec<TableInstance> {
    let input = &data.tables[&TableName::public("players")];
    let mut teams = Vec::<(&CellValue, Vec<usize>)>::new();
    for index in 0..input.rows.len() {
        let team = cell(input, index, "team");
        match teams.iter_mut().find(|(known, _)| *known == team) {
            Some((_, members)) => members.push(index),
            None => teams.push((team, vec![index])),
        }
    }
    let mut outputs = vec![Vec::new()];
    for (_, members) in teams {
        let choices = prefixes(&ranked(input, members, column), count);
        outputs = outputs
            .iter()
            .flat_map(|rows| choices.iter().map(|choice| [&rows[..], &choice[..]].concat()))
            .collect();
    }
    outputs.into_iter().map(|rows| table_rows(&[column], rows)).collect()
}

fn ranked(
    input: &TableInstance,
    indices: impl IntoIterator<Item = usize>,
    column: &str,
) -> Vec<(Option<i128>, Row)> {
    indices
        .into_iter()
        .map(|index| {
            let score = cell(input, index, "score");
            let rank = if let CellValue::Int(n) = score {
                Some(*n)
            } else {
                assert_eq!(score, &CellValue::Null);
                None
            };
            (rank, row([cell(input, index, column).clone()]))
        })
        .collect()
}

fn check_pairs(data: &Db, plan: &RelationalExpression, outputs: &[TableInstance]) -> bool {
    assert!(!outputs.is_empty());
    let host = CatalogHost { catalog: &data.catalog };
    let subject = Relation::from_plan(&data.catalog, plan.clone()).unwrap();
    let site = Site { subject: &subject, host: &host, form: Form::Law };
    let mut stable = true;
    for first in outputs {
        for second in outputs {
            let world = World::new(first, &data.tables).with_comparison(second);
            let verdict = holds(&deterministic(), &site, &world).unwrap();
            assert_eq!(verdict, assert_bag_eq(first, second).is_ok(), "{first:?} vs {second:?}");
            stable &= verdict;
        }
    }
    stable
}

#[test]
fn enumeration_exercises_stable_and_unstable_limits() {
    let mut verdicts = BTreeSet::new();
    for input in ["", "30 11; 30 NULL", "30 11; 30 11; 30 NULL", "3 7; 2 NULL; 1 7; 1 NULL"] {
        let data = players(input);
        for count in 0..=3 {
            for column in ["score", "value"] {
                let plan = project_columns(top(LimitId(0), count, &["score"]), &[column]);
                let outputs = legal_outputs(&data, column, count);
                verdicts.insert(check_pairs(&data, &plan, &outputs));
            }
        }
    }
    assert_eq!(verdicts, BTreeSet::from([false, true]));
}

fn check_pinned(data: &Db, plan: &RelationalExpression, outputs: &[TableInstance]) {
    let stable = check_pairs(data, plan, outputs);
    let input = &data.tables[&TableName::public("players")];
    let bound = input.rows.len().max(1);
    let outcome = pinned_outcome(&data.catalog, plan, &deterministic(), &data.tables, bound);
    let violation = violation_up_to(outcome, bound);
    assert_eq!(violation.is_none(), stable, "{input:?}, {plan:?}, {violation:?}");
    let Some((cx, witness)) = violation else { return };
    assert_bag_eq(input, input_table(&cx, "players")).unwrap();
    assert!(outputs.iter().any(|output| assert_bag_eq(output, &cx.output).is_ok()), "{cx:?}");
    let [value, CellValue::Int(more), CellValue::Int(fewer)] = witness.row.cells.as_slice() else {
        panic!("expected a visible value and two copy counts: {witness:?}");
    };
    let copies = |table: &TableInstance| {
        let count = table.rows.iter().filter(|row| row.cells.first() == Some(value)).count();
        i128::try_from(count).unwrap()
    };
    let actual = copies(&cx.output);
    let explains = outputs.iter().any(|output| {
        let other = copies(output);
        (actual.max(other), actual.min(other)) == (*more, *fewer)
    });
    assert!(more > fewer && explains, "{witness:?} for {cx:?}, legal outputs {outputs:?}");
}

#[test]
fn pinned_limits_agree_with_every_legal_visible_bag() {
    for (input, column, count) in [
        ("30 11; 30 NULL", "value", 0),
        ("30 11; 30 NULL", "value", 1),
        ("30 11; 30 NULL", "score", 1),
        ("30 11; 30 11; 30 NULL", "value", 2),
        ("40 11; 40 12; 30 11; 30 12", "value", 3),
        ("30 11; NULL 11; NULL 12", "value", 2),
        ("30 11; 30 12", "value", 3),
    ] {
        let data = players(input);
        let plan = project_columns(top(LimitId(0), count, &["score"]), &[column]);
        check_pinned(&data, &plan, &legal_outputs(&data, column, count));
    }
}

#[test]
fn pinned_cutoffs_per_group_agree_with_every_legal_choice_in_all_groups_at_once() {
    let tied_twice = "1 30 11; 1 30 12; 2 20 13; 2 20 14";
    for (input, column, count, choices) in [
        ("", "value", 1, 1),
        ("1 30 11; 1 30 12; 2 20 13", "value", 0, 1),
        (tied_twice, "value", 1, 4),
        (tied_twice, "team", 1, 4),
        (tied_twice, "value", 2, 4),
        ("NULL 30 11; NULL 30 12; 1 30 13", "value", 1, 2),
        ("NULL 30 11; NULL 20 12; 1 10 13", "value", 1, 1),
        ("1 30 11; 1 30 12; 1 30 13; 2 20 14", "value", 2, 6),
        ("1 30 11; 1 30 11; 1 20 12; 2 20 NULL", "value", 1, 2),
        ("1 NULL 11; 1 NULL 12; 2 NULL 13", "value", 1, 2),
    ] {
        let data = db(&[("players", "team int, score int, value int", input)]);
        let plan = project_columns(top_per(&["team"], LimitId(0), count, &["score"]), &[column]);
        let outputs = legal_outputs_per_team(&data, column, count);
        assert_eq!(outputs.len(), choices, "{input}, {count} per team");
        check_pinned(&data, &plan, &outputs);
    }
}

#[test]
fn a_cutoff_per_group_without_sort_keys_keeps_any_row_of_each_group() {
    let data = db(&[("players", "team int, score int, value int", "1 30 11; 1 20 12; 2 10 13")]);
    let limited = |column| project_columns(top_per(&["team"], LimitId(0), 1, &[]), &[column]);
    check_pinned(&data, &limited("value"), &[rows("value", "11; 13"), rows("value", "12; 13")]);
    check_pinned(&data, &limited("team"), &[rows("team", "1; 2")]);
}

#[test]
fn one_choice_per_group_is_stable_under_a_unique_key_and_only_then() {
    let data = players("30 11; 30 12; NULL 13");
    for (order, outputs) in [
        (&["value"][..], vec![rows("value", "12; 13")]),
        (&[][..], vec![rows("value", "11; 13"), rows("value", "12; 13")]),
    ] {
        let plan = project_columns(top_per(&["score"], LimitId(0), 1, order), &["value"]);
        check_pinned(&data, &plan, &outputs);
    }
}

#[test]
fn grouping_distinguishes_complete_sort_keys_from_a_partial_key() {
    let data = players("30 11; 30 12; 30 NULL; 30 12");
    for (keys, count, values) in [
        (&["score", "value"][..], 1, &["12"][..]),
        (&["score"][..], 1, &["11", "12", "NULL"][..]),
        (&["score"][..], 2, &["11; 12", "12; NULL", "11; NULL"][..]),
        (&["score"][..], 3, &["11; 12; NULL"][..]),
    ] {
        let groups = aggregate(
            scan("players", None),
            vec![uref("score"), uref("value")],
            vec![agg_count_star("copies")],
        );
        let limited = top(LimitId(0), count, keys).map_inputs(|_| groups.clone());
        let plan = project_columns(limited, &["value"]);
        let outcomes = values.iter().map(|v| rows("value", v)).collect::<Vec<_>>();
        check_pinned(&data, &plan, &outcomes);
        if keys.len() == 2 {
            let spec = verifier(data.catalog.clone(), 4).spec(&deterministic());
            let verdict = spec.law_holds(&plan, &deterministic(), &data.tables, &outcomes[0]);
            assert_eq!(verdict, Ok(true));
        }
    }
}

#[test]
fn a_unique_secondary_key_resolves_the_tie() {
    let data = players("30 11; 30 12");
    let plan = project_columns(top(LimitId(0), 1, &["score", "value"]), &["value"]);
    check_pinned(&data, &plan, &[rows("value", "12")]);
}

#[test]
fn a_tied_winner_can_change_only_the_number_of_identical_rows() {
    let data = players("30 11; 30 12");
    let winner = rename(top(LimitId(0), 1, &["score"]), "winner");
    let on = lte(qcol("p", "value"), qcol("winner", "value"));
    let joined = join(JoinKind::Inner, winner, scan("players", Some("p")), on);
    let plan = project(joined, vec![(qcol("p", "score"), "score")]);
    check_pinned(&data, &plan, &[rows("score", "30"), rows("score", "30; 30")]);
}

#[test]
fn repeated_materialized_reads_share_a_winner_but_distinct_limits_can_disagree() {
    let data = players("30 11; 30 12");
    let winner = |id| top(id, 1, &["score"]);
    let left = rename(winner(LimitId(0)), "a");
    let matched = rows("matched", "1");
    for (id, outputs) in
        [(LimitId(0), vec![matched.clone()]), (LimitId(1), vec![matched, rows("matched", "")])]
    {
        let right = rename(winner(id), "b");
        let on = eq(qcol("a", "value"), qcol("b", "value"));
        let joined = join(JoinKind::Inner, left.clone(), right, on);
        let plan = project(joined, vec![(int_lit(1), "matched")]);
        check_pinned(&data, &plan, &outputs);
    }
}

#[test]
fn one_observed_winner_is_insufficient_to_judge_a_limit() {
    let data = players("30 11; 30 12");
    let plan = project_columns(top(LimitId(0), 1, &["score"]), &["value"]);
    let call = deterministic();
    let spec = verifier(data.catalog, 2).spec(&call);
    let verdict = spec.law_holds(&plan, &call, &data.tables, &rows("value", "11"));
    assert_eq!(verdict, Err(LawError::from(WorldError::MissingComparison)));
}
