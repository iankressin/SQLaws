use std::collections::BTreeMap;

use sqlws_ir::{
    CellValue, CivilDate, ColumnName, Date, IrError, Message, Numeric, Piece, Probe, SqlType,
    TableInstance,
};

use crate::call::{Args, Call, Value};
use crate::counted::rows_behind;
use crate::example::{Example, ExampleTable, column, count_by, int_table, select_where, text};
use crate::host::TableRef;
use crate::law::{Law, LawDoc, LawError};
use crate::params::{Form, Param, Params, SubjectFields};
use crate::relation::Relation;
use crate::shared::eval::strictly_less;
use crate::shared::keys::key_values;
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
    behind: Option<ColumnName>,
}

type Bounds<'a> = (&'a CellValue, &'a CellValue);
type Compared<'c> = (Relation<'c>, Vec<ColumnName>);

#[must_use]
pub fn no_overlap(
    subject: Option<TableRef>,
    start: ColumnName,
    end: ColumnName,
    by: Vec<ColumnName>,
) -> Call {
    NoOverlap::call_on(subject)
        .with("start", Value::Column(start))
        .with("end", Value::Column(end))
        .with("by", Value::Columns(by))
}

impl Law for NoOverlap {
    const DOC: LawDoc = LawDoc {
        name: "no_overlap",
        meaning: "No two output rows share overlapping half-open `[start, end)` ranges. With `by = (k1, k2)` (or `by = key`), ranges are checked within each key group, and `NULL` keys form one group (`IS NOT DISTINCT FROM`). An empty range `[x, x)`, an inverted range (`start > end`), and a range with a `NULL` bound overlap nothing. With `behind = total`, the law compares the rows that feed the output column `total`, not the output rows: two rows are a pair when one aggregate adds both to the same output row. `start` and `end` must have compatible orderable types (`int`/`numeric`, `date`, `timestamp`, or `timestamptz`).",
    };
    const PARAMS: Params = Params {
        positional: &[Param::Column("start"), Param::Column("end")],
        options: &[Param::Columns("by"), Param::Column("behind")],
        subject: SubjectFields::TABLE,
    };

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let start = args.column("start")?;
        let end = args.column("end")?;
        let by = args.optional_columns("by")?.unwrap_or_default();
        let behind = args.optional_column("behind")?;
        if behind.is_some() && site.form == Form::Axiom {
            return Err(LawError::OptionInAxiom { law: Self::name(), field: "behind" });
        }
        let law = Self { start, end, by, behind };
        let Some(output) = &law.behind else {
            law.check_columns(site.subject)?;
            return Ok(law);
        };
        for counted in rows_behind(&Self::name(), site.subject, output)? {
            law.check_columns(&counted.rows)?;
        }
        Ok(law)
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        let mut probes = Vec::new();
        for (rows, keys) in self.compared(site)? {
            let pairs = two_rows(rows, |a, b| self.overlaps(a, b, &keys))?;
            let says = self.sentence(&pairs)?;
            probes.extend(pairs.into_probes(says));
        }
        Ok(probes)
    }

    fn counted<'c>(&self, site: &Site<'c>) -> Result<Vec<Relation<'c>>, LawError> {
        if self.behind.is_none() {
            return Ok(Vec::new());
        }
        Ok(self.compared(site)?.into_iter().map(|(rows, _)| rows).collect())
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        if self.behind.is_none() {
            return self.apart(world.subject(), &self.by);
        }
        let own = self.columns().len();
        for rows in world.counted()? {
            let groups = rows.columns.iter().skip(own);
            let keys: Vec<ColumnName> = self.by.iter().chain(groups).cloned().collect();
            if !self.apart(rows, &keys)? {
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
        examples.extend(behind_examples());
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

    fn check_columns(&self, rows: &Relation<'_>) -> Result<(), LawError> {
        let start_type = orderable_type(rows, &self.start)?;
        let end_type = orderable_type(rows, &self.end)?;
        if !keys_comparable(start_type, end_type) {
            return Err(LawError::BoundTypeMismatch {
                law: Self::name(),
                start: self.start.clone(),
                start_type,
                end: self.end.clone(),
                end_type,
            });
        }
        bind_columns(rows, self.by.clone())?;
        Ok(())
    }

    /// Each set of rows to compare, with the columns that the two rows of a pair share.
    fn compared<'c>(&self, site: &Site<'c>) -> Result<Vec<Compared<'c>>, LawError> {
        let columns = self.columns();
        let Some(output) = &self.behind else {
            return Ok(vec![(site.subject.clone().keep(&columns)?, self.by.clone())]);
        };
        let counted = rows_behind(&Self::name(), site.subject, output)?.into_iter();
        let compared = counted.map(|counted| {
            let (rows, groups) = counted.keep(&columns)?;
            Ok((rows, [self.by.as_slice(), &groups].concat()))
        });
        compared.collect()
    }

    fn apart(&self, rows: &TableInstance, keys: &[ColumnName]) -> Result<bool, WorldError> {
        let starts = cells(rows, &self.start)?;
        let ends = cells(rows, &self.end)?;
        let keys = row_keys(rows, keys)?;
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

    // SQL: half-open ranges [s, e) overlap only when both are non-empty (s < e) and each starts
    // before the other ends; a NULL bound makes `<` UNKNOWN, which counts as no overlap.
    fn overlaps(
        &self,
        a: &Relation<'_>,
        b: &Relation<'_>,
        keys: &[ColumnName],
    ) -> Result<TwoValued, IrError> {
        let (a_start, a_end) = (a.col(&self.start)?, a.col(&self.end)?);
        let (b_start, b_end) = (b.col(&self.start)?, b.col(&self.end)?);
        Ok(all([
            same_columns(a, b, keys)?,
            is_true(lt(a_start.clone(), a_end.clone())),
            is_true(lt(b_start.clone(), b_end.clone())),
            is_true(lt(a_start, b_end)),
            is_true(lt(b_start, a_end)),
        ]))
    }

    fn sentence(&self, pairs: &PairProbes<'_>) -> Result<Message, IrError> {
        let keys = self.by.iter().map(|key| Ok((key.clone(), pairs.left(key)?)));
        let mut pieces = key_values("key ", keys.collect::<Result<Vec<_>, IrError>>()?);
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
    let example = |name, rows: &[[Option<i128>; 2]], holds| {
        let ranges = int_table("ranges", ["open_time", "close_time"], rows);
        table_example(name, ranges, ranges_call(), holds)
    };
    let (one, two, three, five) = (Some(1), Some(2), Some(3), Some(5));
    vec![
        example("empty_table", &[], true),
        example("adjacent_half_open", &[[one, three], [three, five]], true),
        example("empty_range_inside", &[[one, five], [two, two]], true),
        example("inverted_range_inside", &[[Some(0), Some(10)], [five, one]], true),
        example(
            "null_bounds_ignored",
            &[[one, five], [None, five], [one, None], [None, None]],
            true,
        ),
        example("duplicate_empty_ranges", &[[two, two], [two, two]], true),
        example("duplicate_non_empty_ranges", &[[one, five], [one, five]], false),
        example("overlapping_distinct_ranges", &[[one, five], [three, Some(7)]], false),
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
    let example = |name, ranges: &[(Option<&str>, i128, i128, i128)], holds| {
        let rows = ranges.iter().map(|&(token, interval, start, end)| {
            let token = token.map_or(CellValue::Null, text);
            vec![token, CellValue::Int(interval), CellValue::Int(start), CellValue::Int(end)]
        });
        let candles = ExampleTable::public("candles", &columns, rows.collect());
        table_example(name, candles, call.clone(), holds)
    };
    let (btc, eth) = (Some("BTC"), Some("ETH"));
    vec![
        example(
            "same_ranges_different_keys",
            &[(btc, 60, 1, 5), (btc, 300, 3, 7), (eth, 60, 1, 5)],
            true,
        ),
        example("null_key_separate_from_present_key", &[(btc, 60, 1, 5), (None, 60, 1, 5)], true),
        example("null_keys_form_one_group_and_fail", &[(None, 60, 1, 5), (None, 60, 3, 7)], false),
        example("overlapping_same_key_fails", &[(btc, 60, 1, 5), (btc, 60, 3, 7)], false),
        example("duplicate_keyed_non_empty_fails", &[(btc, 60, 1, 5), (btc, 60, 1, 5)], false),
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
    let (one, three, five) = (Some(1), Some(3), Some(5));
    let candle_rows = [[Some(60), one, three], [Some(300), one, five], [Some(60), three, five]];
    let candles = int_table("candles", ["interval", "open_time", "close_time"], &candle_rows);
    let out = int_table("out", ["open_time", "close_time"], &[[one, three], [three, five]]);
    let query =
        select_where("candles", "c", &["open_time", "close_time"], eq(column("interval"), int(60)));
    let name = "query_where_isolates_non_overlapping_interval";
    Example::new(name, vec![candles], out, ranges_call(), true).with_query(query)
}

fn behind_examples() -> Vec<Example> {
    let example = |name, keys: &[&str], argument, rows: &[[Option<i128>; 4]], out, holds| {
        let columns = ["period", "open_time", "close_time", "units"];
        let readings = int_table("readings", columns, rows);
        let call = ranges_call().with("behind", Value::column("total"));
        let query = count_by("readings", keys, argument, "total");
        Example::new(name, vec![readings], out, call, holds).with_query(query)
    };
    let total = |count| int_table("out", ["total"], &[[Some(count)]]);
    let totals = |rows: &[[Option<i128>; 2]]| int_table("out", ["period", "total"], rows);
    let (hour, day, one) = (Some(60), Some(1440), Some(1));
    let (three, five, seven) = (Some(3), Some(5), Some(7));
    let first = [hour, one, five, one];
    vec![
        example("behind_empty_table", &[], None, &[], total(0), true),
        example("behind_null_bound", &[], None, &[first, [hour, None, five, one]], total(2), true),
        example("behind_duplicate_row", &[], None, &[first, first], total(2), false),
        example("behind_overlap", &[], None, &[first, [day, three, seven, one]], total(2), false),
        example(
            "behind_two_groups",
            &["period"],
            Some("units"),
            &[first, [day, three, seven, one]],
            totals(&[[hour, one], [day, one]]),
            true,
        ),
        example(
            "behind_null_keys_form_one_group_and_fail",
            &["period"],
            Some("units"),
            &[[None, one, five, one], [None, three, seven, one]],
            totals(&[[None, Some(2)]]),
            false,
        ),
        example(
            "behind_null_argument_is_not_counted",
            &["period"],
            Some("units"),
            &[first, [hour, three, seven, None]],
            totals(&[[hour, one]]),
            true,
        ),
    ]
}
