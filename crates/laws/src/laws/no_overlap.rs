use std::collections::BTreeMap;

use sqlws_ir::{
    CellValue, CivilDate, ColumnName, Date, IrError, Message, Numeric, Piece, Probe, SqlType,
};

use crate::call::{Args, Call, Value};
use crate::example::{Example, ExampleTable, column, int_cell, select_where, text};
use crate::law::{Law, LawDoc, LawError};
use crate::params::{Param, Params, SubjectFields};
use crate::relation::Relation;
use crate::shared::eval::strictly_less;
use crate::shared::logic::{TwoValued, all, eq, int, is_true, lt};
use crate::shared::options::by::{
    KeyCell, bind_columns, keys_comparable, row_keys, same_columns, unique_columns,
};
use crate::shared::pairs::{PairProbes, two_rows};
use crate::shared::world::{World, WorldError, cells};
use crate::site::Site;

const MOST_CANDIDATE_BOUNDS: usize = 3;
const MOST_CANDIDATE_KEYS: usize = 2;

#[derive(Debug, Clone)]
pub(crate) struct NoOverlap {
    start: ColumnName,
    end: ColumnName,
    by: Vec<ColumnName>,
}

type Bounds<'a> = (&'a CellValue, &'a CellValue);

impl Law for NoOverlap {
    const DOC: LawDoc = LawDoc {
        name: "no_overlap",
        meaning: "No two output rows share overlapping half-open `[start, end)` ranges. With `by = (k1, k2)` (or `by = key`), ranges are checked within each key group, and `NULL` keys form one group (`IS NOT DISTINCT FROM`). An empty range `[x, x)`, an inverted range (`start > end`), and a range with a `NULL` bound overlap nothing. `start` and `end` must have compatible orderable types (`int`/`numeric`, `date`, `timestamp`, or `timestamptz`).",
    };
    const PARAMS: Params = Params {
        positional: &[Param::Column("start"), Param::Column("end")],
        options: &[Param::Columns("by")],
        subject: SubjectFields::TABLE,
    };

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let start = args.column("start")?;
        let end = args.column("end")?;
        let by = args.optional_columns("by")?;
        let start_type = orderable_type(site.subject, &start)?;
        let end_type = orderable_type(site.subject, &end)?;
        if !keys_comparable(start_type, end_type) {
            return Err(LawError::BoundTypeMismatch {
                law: Self::name(),
                start,
                start_type,
                end,
                end_type,
            });
        }
        let by = bind_columns(site.subject, by)?;
        Ok(Self { start, end, by })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        let rows = site.subject.clone().keep(&self.columns())?;
        let pairs = two_rows(rows, |a, b| self.overlaps(a, b))?;
        let says = self.sentence(&pairs)?;
        Ok(pairs.into_probes(says))
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        let rows = world.subject();
        let starts = cells(rows, &self.start)?;
        let ends = cells(rows, &self.end)?;
        let keys = row_keys(rows, &self.by)?;
        let mut groups: BTreeMap<Vec<KeyCell>, Vec<Bounds<'_>>> = BTreeMap::new();
        for ((start, end), key) in starts.into_iter().zip(ends).zip(keys) {
            if strictly_less(start, end)? {
                groups.entry(key).or_default().push((start, end));
            }
        }
        for ranges in groups.values() {
            if any_overlap(ranges)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn candidates(site: &Site<'_>) -> Vec<Call> {
        let columns = unique_columns(site.subject);
        bound_pairs(&columns)
            .into_iter()
            .flat_map(|(start, end)| bound_calls(&columns, start, end))
            .collect()
    }

    fn examples() -> Vec<Example> {
        let mut examples = unkeyed_examples();
        examples.extend(keyed_examples());
        examples.extend(mixed_examples().into_iter().flatten());
        examples.extend(date_examples().into_iter().flatten());
        examples.push(query_example());
        examples
    }
}

impl NoOverlap {
    fn columns(&self) -> Vec<ColumnName> {
        let mut columns: Vec<ColumnName> = Vec::new();
        for column in [&self.start, &self.end].into_iter().chain(&self.by) {
            if !columns.contains(column) {
                columns.push(column.clone());
            }
        }
        columns
    }

    // SQL half-open ranges [s, e) overlap only when both are non-empty (s < e) and each starts
    // before the other ends; a NULL bound makes `<` UNKNOWN, which counts as no overlap.
    fn overlaps(&self, a: &Relation<'_>, b: &Relation<'_>) -> Result<TwoValued, IrError> {
        let (a_start, a_end) = (a.col(&self.start)?, a.col(&self.end)?);
        let (b_start, b_end) = (b.col(&self.start)?, b.col(&self.end)?);
        Ok(all([
            same_columns(a, b, &self.by)?,
            is_true(lt(a_start.clone(), a_end.clone())),
            is_true(lt(b_start.clone(), b_end.clone())),
            is_true(lt(a_start, b_end)),
            is_true(lt(b_start, a_end)),
        ]))
    }

    fn sentence(&self, pairs: &PairProbes<'_>) -> Result<Message, IrError> {
        let mut pieces = Vec::new();
        for (position, key) in self.by.iter().enumerate() {
            let lead = if position == 0 { "key " } else { ", " };
            pieces.push(Piece::Text(format!("{lead}{key} = ")));
            pieces.push(Piece::Value(pairs.left(key)?));
        }
        let lead = if pieces.is_empty() { "" } else { ": " };
        pieces.extend([
            Piece::Text(format!("{lead}[{}, {}): [", self.start, self.end)),
            Piece::Value(pairs.left(&self.start)?),
            Piece::Text(String::from(", ")),
            Piece::Value(pairs.left(&self.end)?),
            Piece::Text(String::from(") overlaps [")),
            Piece::Value(pairs.right(&self.start)?),
            Piece::Text(String::from(", ")),
            Piece::Value(pairs.right(&self.end)?),
            Piece::Text(String::from(")")),
        ]);
        Ok(Message(pieces))
    }
}

fn orderable_type(subject: &Relation<'_>, column: &ColumnName) -> Result<SqlType, LawError> {
    let actual = subject.column_type(column)?;
    if !actual.is_orderable() {
        return Err(LawError::NotOrderable {
            law: NoOverlap::name(),
            column: column.clone(),
            actual,
        });
    }
    Ok(actual)
}

fn any_overlap(ranges: &[Bounds<'_>]) -> Result<bool, WorldError> {
    for (index, (a_start, a_end)) in ranges.iter().enumerate() {
        for (b_start, b_end) in ranges.get(index + 1..).unwrap_or_default() {
            if strictly_less(a_start, b_end)? && strictly_less(b_start, a_end)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn bound_pairs(columns: &[(ColumnName, SqlType)]) -> Vec<(&ColumnName, &ColumnName)> {
    let mut chosen = Vec::new();
    for (index, (start, start_type)) in columns.iter().enumerate() {
        for (end, end_type) in columns.get(index + 1..).unwrap_or_default() {
            if start_type.is_orderable()
                && end_type.is_orderable()
                && keys_comparable(*start_type, *end_type)
            {
                chosen.push((start, end));
            }
        }
    }
    chosen.truncate(MOST_CANDIDATE_BOUNDS);
    chosen
}

fn bound_calls(
    columns: &[(ColumnName, SqlType)],
    start: &ColumnName,
    end: &ColumnName,
) -> Vec<Call> {
    let unkeyed = NoOverlap::call()
        .with("start", Value::Column(start.clone()))
        .with("end", Value::Column(end.clone()));
    let keys: Vec<ColumnName> = columns
        .iter()
        .map(|(name, _)| name)
        .filter(|name| *name != start && *name != end)
        .take(MOST_CANDIDATE_KEYS)
        .cloned()
        .collect();
    let keyed = (1..=keys.len()).map(|length| {
        let by = keys.iter().take(length).cloned().collect();
        unkeyed.clone().with("by", Value::Columns(by))
    });
    std::iter::once(unkeyed.clone()).chain(keyed).collect()
}

fn ranges_call() -> Call {
    NoOverlap::call()
        .with("start", Value::column("open_time"))
        .with("end", Value::column("close_time"))
}

fn table_example(name: &'static str, table: ExampleTable, call: Call, holds: bool) -> Example {
    Example::new(name, Vec::new(), table, call, holds)
}

fn unkeyed_examples() -> Vec<Example> {
    let ranges = |rows: &[(Option<i128>, Option<i128>)]| {
        let rows = rows.iter().map(|(start, end)| vec![int_cell(*start), int_cell(*end)]).collect();
        let columns = [("open_time", SqlType::Int), ("close_time", SqlType::Int)];
        ExampleTable::public("ranges", &columns, rows)
    };
    let example = |name, rows: &[(Option<i128>, Option<i128>)], holds| {
        table_example(name, ranges(rows), ranges_call(), holds)
    };
    let (one, two, three, five) = (Some(1), Some(2), Some(3), Some(5));
    vec![
        example("empty_table", &[], true),
        example("adjacent_half_open", &[(one, three), (three, five)], true),
        example("empty_range_inside", &[(one, five), (two, two)], true),
        example("inverted_range_inside", &[(Some(0), Some(10)), (five, one)], true),
        example(
            "null_bounds_ignored",
            &[(one, five), (None, five), (one, None), (None, None)],
            true,
        ),
        example("duplicate_empty_ranges", &[(two, two), (two, two)], true),
        example("duplicate_non_empty_ranges", &[(one, five), (one, five)], false),
        example("overlapping_distinct_ranges", &[(one, five), (three, Some(7))], false),
    ]
}

fn keyed_examples() -> Vec<Example> {
    let columns = [
        ("token", SqlType::Text),
        ("interval", SqlType::Int),
        ("open_time", SqlType::Int),
        ("close_time", SqlType::Int),
    ];
    let call = ranges_call().with("by", Value::columns(&["token", "interval"]));
    let row = |token: Option<&str>, interval: i128, start: i128, end: i128| {
        let token = token.map_or(CellValue::Null, text);
        vec![token, CellValue::Int(interval), CellValue::Int(start), CellValue::Int(end)]
    };
    let example = |name, rows, holds| {
        table_example(name, ExampleTable::public("candles", &columns, rows), call.clone(), holds)
    };
    let (btc, eth) = (Some("BTC"), Some("ETH"));
    vec![
        example(
            "same_ranges_different_keys",
            vec![row(btc, 60, 1, 5), row(btc, 300, 3, 7), row(eth, 60, 1, 5)],
            true,
        ),
        example(
            "null_key_separate_from_present_key",
            vec![row(btc, 60, 1, 5), row(None, 60, 1, 5)],
            true,
        ),
        example(
            "null_keys_form_one_group_and_fail",
            vec![row(None, 60, 1, 5), row(None, 60, 3, 7)],
            false,
        ),
        example("overlapping_same_key_fails", vec![row(btc, 60, 1, 5), row(btc, 60, 3, 7)], false),
        example(
            "duplicate_keyed_non_empty_fails",
            vec![row(btc, 60, 1, 5), row(btc, 60, 1, 5)],
            false,
        ),
    ]
}

fn mixed_examples() -> Option<Vec<Example>> {
    let number = |text: &str| Numeric::parse_output(text).ok().map(CellValue::Numeric);
    let columns = [("open_time", SqlType::Int), ("close_time", SqlType::Numeric)];
    let mixed = |rows| ExampleTable::public("mixed", &columns, rows);
    let touch =
        vec![vec![CellValue::Int(1), number("3.0")?], vec![CellValue::Int(3), number("4.5")?]];
    let overlap =
        vec![vec![CellValue::Int(1), number("3.5")?], vec![CellValue::Int(3), number("5.0")?]];
    Some(vec![
        table_example("int_and_numeric_bounds_touch", mixed(touch), ranges_call(), true),
        table_example("int_and_numeric_bounds_overlap", mixed(overlap), ranges_call(), false),
    ])
}

fn date_examples() -> Option<Vec<Example>> {
    let day = |day: u8| Date::from_civil(CivilDate::new(2026, 11, day)).map(CellValue::Date);
    let columns = [("check_in", SqlType::Date), ("check_out", SqlType::Date)];
    let bookings = |rows| ExampleTable::public("bookings", &columns, rows);
    let call = NoOverlap::call()
        .with("start", Value::column("check_in"))
        .with("end", Value::column("check_out"));
    let touch = vec![vec![day(1)?, day(5)?], vec![day(5)?, day(8)?]];
    let overlap = vec![vec![day(1)?, day(6)?], vec![day(5)?, day(8)?]];
    Some(vec![
        table_example("date_ranges_touch", bookings(touch), call.clone(), true),
        table_example("date_ranges_overlap", bookings(overlap), call, false),
    ])
}

fn query_example() -> Example {
    let int_row = |values: &[i128]| values.iter().copied().map(CellValue::Int).collect();
    let columns =
        [("interval", SqlType::Int), ("open_time", SqlType::Int), ("close_time", SqlType::Int)];
    let candles = ExampleTable::public(
        "candles",
        &columns,
        vec![int_row(&[60, 1, 3]), int_row(&[300, 1, 5]), int_row(&[60, 3, 5])],
    );
    let out = ExampleTable::public(
        "out",
        &[("open_time", SqlType::Int), ("close_time", SqlType::Int)],
        vec![int_row(&[1, 3]), int_row(&[3, 5])],
    );
    let query =
        select_where("candles", "c", &["open_time", "close_time"], eq(column("interval"), int(60)));
    let name = "query_where_isolates_non_overlapping_interval";
    Example::new(name, vec![candles], out, ranges_call(), true).with_query(query)
}
