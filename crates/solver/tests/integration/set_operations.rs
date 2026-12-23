use crate::support::pin::largest_table;
use crate::support::prelude::*;

const OPERATIONS: [(&str, Operation); 4] = [
    ("UNION ALL", union_all),
    ("UNION", |left, right| distinct(union_all(left, right))),
    ("INTERSECT", |left, right| matched(JoinKind::Semi, left, right)),
    ("EXCEPT", |left, right| matched(JoinKind::Anti, left, right)),
];

type Operation = fn(RelationalExpression, RelationalExpression) -> RelationalExpression;

fn matched(
    kind: JoinKind,
    left: RelationalExpression,
    right: RelationalExpression,
) -> RelationalExpression {
    let same = |name| {
        let (l, r) = (qcol("l", name), qcol("r", name));
        or(and(is_null(l.clone()), is_null(r.clone())), eq(l, r))
    };
    let joined = join(kind, rename(left, "l"), rename(right, "r"), and(same("x"), same("y")));
    distinct(project(joined, vec![(qcol("l", "x"), "x"), (qcol("l", "y"), "y")]))
}

fn branch(table: &str) -> RelationalExpression {
    project_columns(scan(table, None), &["x", "y"])
}

fn same_as_prior() -> Call {
    Call::new(LawName::new("same_as")).with("reference", Value::Reference("prior.sql".to_owned()))
}

fn assert_same_copies(ddl: &str, [a, b]: [&str; 2], expected: [&str; 4]) {
    for ((name, operation), rows) in OPERATIONS.into_iter().zip(expected) {
        let plan = operation(branch("a"), branch("b"));
        let different = expected.into_iter().find(|other| *other != rows);
        for prior in std::iter::once(rows).chain(different) {
            let data = db(&[("a", ddl, a), ("b", ddl, b), ("prior", ddl, prior)]);
            if prior == rows {
                data.assert_replays(&plan, "x y", rows);
            }
            let bound = largest_table(&data.tables);
            let law = same_as_prior();
            let outcome = pinned_outcome(&data.catalog, &plan, &law, &data.tables, bound);
            let proven = matches!(outcome, Outcome::Proven { .. });
            assert_eq!(proven, prior == rows, "{a} {name} {b} against {prior}: {outcome:?}");
        }
    }
}

#[test]
fn copies_match_duckdb_across_branches_with_duplicates_and_nulls() {
    let shared = ["1 1; NULL NULL; 1 1; NULL NULL", "1 1; NULL NULL", "1 1; NULL NULL", ""];
    assert_same_copies("x int, y int", ["1 1; NULL NULL"; 2], shared);
}

#[test]
fn copies_match_duckdb_when_only_one_column_is_null() {
    let disjoint = ["1 NULL; 1 NULL; NULL 1", "1 NULL; NULL 1", "", "1 NULL"];
    assert_same_copies("x int, y int", ["1 NULL; 1 NULL", "NULL 1"], disjoint);
}

#[test]
fn copies_match_duckdb_when_either_branch_is_empty() {
    for (branches, expected) in [
        (["", "1 1; 1 1"], ["1 1; 1 1", "1 1", "", ""]),
        (["1 1; 1 1", ""], ["1 1; 1 1", "1 1", "", "1 1"]),
        (["", ""], [""; 4]),
    ] {
        assert_same_copies("x int, y int", branches, expected);
    }
}

#[test]
fn copies_match_duckdb_for_numeric_and_text_rows() {
    let expected = ["1.0 'a'; 2.5 NULL; 1.0 'a'", "1.0 'a'; 2.5 NULL", "1.0 'a'", "2.5 NULL"];
    let branches = ["1.0 'a'; 2.5 NULL", "1.00 'a'"];
    assert_same_copies("x numeric, y text", branches, expected);
}

#[test]
fn only_union_all_repeats_a_row_and_each_branch_decides_nullability() {
    let catalog =
        tables(&[("a", "x int not null, y int not null"), ("b", "x int not null, y int")]);
    let check = verifier(catalog, 2)
        .with(vec![unique_axiom("a", &["x", "y"], false), unique_axiom("b", &["x", "y"], false)]);
    let unique = unique_law(&["x", "y"], false);
    let not_null = not_null_law("y");
    for ((name, operation), [repeats, returns_null]) in
        OPERATIONS.into_iter().zip([[true, true], [false, true], [false, false], [false, false]])
    {
        let plan = operation(branch("a"), branch("b"));
        let sql = render_sql(&plan);
        for (law, violated) in [(&unique, repeats), (&not_null, returns_null)] {
            if violated {
                check.violates(&plan, law, &sql);
            } else {
                check.proves(&plan, law);
            }
        }
        let reversed = operation(branch("b"), branch("a"));
        assert_eq!(check.violation(&reversed, &unique).is_some(), repeats, "{name}");
    }
    let nullable_first = matched(JoinKind::Anti, branch("b"), branch("a"));
    check.violates(&nullable_first, &not_null, &render_sql(&nullable_first));
}
