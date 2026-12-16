use std::collections::{BTreeMap, BTreeSet};

use sqlws_laws::Value;

use super::temporal_pool::{date_pool, timestamp_pool};
use crate::support::prelude::*;

const INT_DOMAIN: [i128; 5] = [-2, -1, 0, 1, 2];
const BOOL_DOMAIN: [bool; 2] = [false, true];
const TEXT_DOMAIN: [&str; 3] = ["a", "b", "s0"];
const OPAQUE_DOMAIN: [&str; 3] = ["v0", "v1", "v2"];
const NUMERIC_DOMAIN: [&str; 10] =
    ["-2", "-1", "0", "1", "2", "0.5", "-0.5", "1.25", "-0.001", "999999.999999"];
const NULL_DENOMINATOR: u64 = 4;
const ATTEMPTS_PER_TARGET: usize = 10;

type Dataset = BTreeMap<TableName, TableInstance>;
type ForeignKeys = BTreeMap<TableName, BTreeMap<ColumnName, BTreeSet<ForeignKeyTarget>>>;

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn gen_range_usize(&mut self, upper_exclusive: usize) -> usize {
        if upper_exclusive <= 1 {
            return 0;
        }
        let upper = u64::try_from(upper_exclusive).unwrap_or(u64::MAX);
        usize::try_from(self.next_u64() % upper).unwrap_or(0)
    }

    fn null_coin(&mut self) -> bool {
        self.next_u64().is_multiple_of(NULL_DENOMINATOR)
    }

    fn pick<T: Clone>(&mut self, items: &[T], fallback: T) -> T {
        items.get(self.gen_range_usize(items.len())).cloned().unwrap_or(fallback)
    }
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
struct ForeignKeyTarget {
    parent_table: TableName,
    parent_column: ColumnName,
}

struct SamplingPlan {
    bound: usize,
    table_order: Vec<TableName>,
    not_null_columns: BTreeMap<TableName, BTreeSet<ColumnName>>,
    foreign_keys: ForeignKeys,
}

enum ColumnSource {
    AlwaysNull,
    ForeignKeyPool { values: Vec<CellValue>, nullable: bool },
    Unconstrained { ty: SqlType, numeric_typmod: Option<NumericTypmod>, nullable: bool },
}

#[must_use]
pub(crate) fn sample_valid_datasets(
    spec: &CallSpec,
    bound: usize,
    seed: u64,
    target_count: usize,
    is_valid: impl Fn(&Dataset) -> bool,
) -> Vec<Dataset> {
    if target_count == 0 {
        return Vec::new();
    }
    let empty: Dataset = spec
        .catalog
        .tables
        .iter()
        .map(|(name, schema)| (name.clone(), table_rows_of(schema, Vec::new())))
        .collect();
    let empty_included = is_valid(&empty);
    let mut accepted = if empty_included { vec![empty] } else { Vec::new() };
    if accepted.len() >= target_count {
        return accepted;
    }
    let plan = build_sampling_plan(spec, bound);
    let mut rng = SplitMix64(seed);
    for _ in 0..target_count.saturating_mul(ATTEMPTS_PER_TARGET) {
        if accepted.len() >= target_count {
            break;
        }
        let candidate = generate_dataset(spec, &plan, &mut rng);
        if !accepted.contains(&candidate) && is_valid(&candidate) {
            accepted.push(candidate);
        }
    }
    if let Some(rest) = accepted.get_mut(usize::from(empty_included)..) {
        rest.sort();
    }
    accepted
}

fn table_rows_of(schema: &TableSchema, rows: Vec<Row>) -> TableInstance {
    TableInstance {
        columns: schema.columns.iter().map(|column| column.name.clone()).collect(),
        rows,
    }
}

fn build_sampling_plan(spec: &CallSpec, bound: usize) -> SamplingPlan {
    let mut not_null_columns: BTreeMap<TableName, BTreeSet<ColumnName>> = BTreeMap::new();
    let mut foreign_keys: ForeignKeys = BTreeMap::new();
    for axiom in &spec.axioms {
        let law = axiom.law().as_str();
        if law == "not_null"
            && let Some((table, column)) = not_null_hint(axiom)
        {
            not_null_columns.entry(table).or_default().insert(column);
        }
        if law == "foreign_key"
            && let Some((child_table, child_column, target)) = foreign_key_hint(axiom)
        {
            let child_columns = foreign_keys.entry(child_table).or_default();
            child_columns.entry(child_column).or_default().insert(target);
        }
    }
    let table_order = topological_table_order(&spec.catalog, &foreign_keys);
    SamplingPlan { bound, table_order, not_null_columns, foreign_keys }
}

fn not_null_hint(axiom: &Call) -> Option<(TableName, ColumnName)> {
    Some((subject_table(axiom).ok()?, column_value(axiom, "column")?))
}

fn foreign_key_hint(axiom: &Call) -> Option<(TableName, ColumnName, ForeignKeyTarget)> {
    let child_table = subject_table(axiom).ok()?;
    let parent = (axiom.get("parent_table"), axiom.get("parent_schema"));
    let (Some(Value::Table(parent_name)), Some(Value::Schema(parent_schema))) = parent else {
        return None;
    };
    let parent_table = TableName::new(parent_schema.clone(), parent_name.clone());
    if parent_table == child_table {
        return None;
    }
    let target =
        ForeignKeyTarget { parent_table, parent_column: column_value(axiom, "parent_column")? };
    Some((child_table, column_value(axiom, "child_column")?, target))
}

fn column_value(axiom: &Call, field: &str) -> Option<ColumnName> {
    let Some(Value::Column(column)) = axiom.get(field) else {
        return None;
    };
    Some(column.clone())
}

fn topological_table_order(catalog: &Catalog, foreign_keys: &ForeignKeys) -> Vec<TableName> {
    let mut parents_of: BTreeMap<TableName, BTreeSet<TableName>> =
        catalog.tables.keys().map(|table| (table.clone(), BTreeSet::new())).collect();
    for (child, cols) in foreign_keys {
        let Some(parents) = parents_of.get_mut(child) else {
            continue;
        };
        let valid_parents = cols
            .values()
            .flatten()
            .filter(|target| catalog.tables.contains_key(&target.parent_table))
            .map(|target| target.parent_table.clone());
        parents.extend(valid_parents);
    }
    let mut ordered = Vec::with_capacity(parents_of.len());
    while !parents_of.is_empty() {
        let next = parents_of
            .iter()
            .find(|(_, parents)| parents.is_empty())
            .or_else(|| parents_of.iter().next())
            .map(|(table, _)| table.clone());
        let Some(table) = next else { break };
        parents_of.remove(&table);
        for parents in parents_of.values_mut() {
            parents.remove(&table);
        }
        ordered.push(table);
    }
    ordered
}

fn generate_dataset(spec: &CallSpec, plan: &SamplingPlan, rng: &mut SplitMix64) -> Dataset {
    let mut generated = BTreeMap::new();
    for table_name in &plan.table_order {
        let Some(schema) = spec.catalog.table(table_name) else {
            continue;
        };
        let row_count = rng.gen_range_usize(plan.bound.saturating_add(1));
        let sources: Option<Vec<ColumnSource>> = match row_count {
            0 => None,
            _ => schema
                .columns
                .iter()
                .map(|column| resolve_column_source(table_name, column, plan, &generated))
                .collect(),
        };
        let rows = match sources {
            Some(sources) => (0..row_count)
                .map(|_| Row {
                    cells: sources.iter().map(|source| sample_cell(source, rng)).collect(),
                })
                .collect(),
            None => Vec::new(),
        };
        generated.insert(table_name.clone(), table_rows_of(schema, rows));
    }
    generated
}

fn resolve_column_source(
    table: &TableName,
    column: &ColumnDef,
    plan: &SamplingPlan,
    generated: &Dataset,
) -> Option<ColumnSource> {
    let not_null_axiom =
        plan.not_null_columns.get(table).is_some_and(|cols| cols.contains(&column.name));
    let nullable = column.nullable && !not_null_axiom;
    let targets = plan.foreign_keys.get(table).and_then(|cols| cols.get(&column.name));
    let Some(targets) = targets.filter(|targets| !targets.is_empty()) else {
        let (ty, numeric_typmod) = (column.ty.sql, column.ty.typmod);
        return Some(ColumnSource::Unconstrained { ty, numeric_typmod, nullable });
    };
    let mut pool = intersect_parent_pools(targets, generated);
    pool.retain(|value| fits_column(value, column.ty.typmod));
    if pool.is_empty() {
        return nullable.then_some(ColumnSource::AlwaysNull);
    }
    Some(ColumnSource::ForeignKeyPool { values: pool, nullable })
}

fn intersect_parent_pools(
    targets: &BTreeSet<ForeignKeyTarget>,
    generated: &Dataset,
) -> Vec<CellValue> {
    let mut iter = targets.iter();
    let Some(first) = iter.next() else {
        return Vec::new();
    };
    let mut pool = collect_non_null_column_values(first, generated);
    for target in iter {
        if pool.is_empty() {
            break;
        }
        let next_values = collect_non_null_column_values(target, generated);
        pool.retain(|value| next_values.contains(value));
    }
    pool.into_iter().collect()
}

fn collect_non_null_column_values(
    target: &ForeignKeyTarget,
    generated: &Dataset,
) -> BTreeSet<CellValue> {
    let Some(parent_instance) = generated.get(&target.parent_table) else {
        return BTreeSet::new();
    };
    let Some(col_idx) = parent_instance.column_index(&target.parent_column) else {
        return BTreeSet::new();
    };
    let cells = parent_instance.rows.iter().filter_map(|row| row.cells.get(col_idx));
    cells.filter(|cell| !cell.is_null()).cloned().collect()
}

fn sample_cell(source: &ColumnSource, rng: &mut SplitMix64) -> CellValue {
    match source {
        ColumnSource::AlwaysNull => CellValue::Null,
        ColumnSource::ForeignKeyPool { nullable: true, .. }
        | ColumnSource::Unconstrained { nullable: true, .. }
            if rng.null_coin() =>
        {
            CellValue::Null
        }
        ColumnSource::ForeignKeyPool { values, .. } => rng.pick(values, CellValue::Null),
        ColumnSource::Unconstrained { ty, numeric_typmod, .. } => {
            sample_unconstrained_value(*ty, *numeric_typmod, rng)
        }
    }
}

fn fits_column(value: &CellValue, numeric_typmod: Option<NumericTypmod>) -> bool {
    let (CellValue::Numeric(numeric), Some(typmod)) = (value, numeric_typmod) else {
        return true;
    };
    numeric.apply_typmod(typmod).is_ok_and(|stored| &stored == numeric)
}

fn sample_unconstrained_value(
    ty: SqlType,
    numeric_typmod: Option<NumericTypmod>,
    rng: &mut SplitMix64,
) -> CellValue {
    match ty {
        SqlType::Int => CellValue::Int(rng.pick(&INT_DOMAIN, 0)),
        SqlType::Bool => CellValue::Bool(rng.pick(&BOOL_DOMAIN, false)),
        SqlType::Text => CellValue::Text(rng.pick(&TEXT_DOMAIN, "a").to_owned()),
        SqlType::Date => CellValue::Date(rng.pick(&date_pool(), Date::INFINITY)),
        SqlType::Timestamp => {
            CellValue::Timestamp(rng.pick(&timestamp_pool(), Timestamp::INFINITY))
        }
        SqlType::TimestampTz => {
            CellValue::TimestampTz(rng.pick(&timestamp_pool(), Timestamp::INFINITY))
        }
        SqlType::Numeric => {
            let domain = NUMERIC_DOMAIN.iter().filter_map(|text| Numeric::parse_output(text).ok());
            let fitting: Vec<CellValue> = domain
                .map(CellValue::Numeric)
                .filter(|value| fits_column(value, numeric_typmod))
                .collect();
            rng.pick(&fitting, CellValue::Null)
        }
        SqlType::Opaque => CellValue::Opaque(rng.pick(&OPAQUE_DOMAIN, "v0").to_owned()),
    }
}
