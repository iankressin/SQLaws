use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{
    Catalog, CellValue, ColumnDef, ColumnName, Date, Numeric, NumericTypmod, Row, SqlType,
    TableInstance, TableName, TableSchema, Timestamp,
};
use sqlws_laws::{Call, Value};

use super::temporal_pool::{date_pool, timestamp_pool};
use crate::support::case::{CallSpec, subject_table};

const INT_DOMAIN: [i128; 5] = [-2, -1, 0, 1, 2];
const BOOL_DOMAIN: [bool; 2] = [false, true];
const TEXT_DOMAIN: [&str; 3] = ["a", "b", "s0"];
const OPAQUE_DOMAIN: [&str; 3] = ["v0", "v1", "v2"];
const NUMERIC_DOMAIN: [&str; 10] =
    ["-2", "-1", "0", "1", "2", "0.5", "-0.5", "1.25", "-0.001", "999999.999999"];
const NULL_DENOMINATOR: u64 = 4;
const ATTEMPTS_PER_TARGET: usize = 10;

type ForeignKeys = BTreeMap<TableName, BTreeMap<ColumnName, BTreeSet<ForeignKeyTarget>>>;

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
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

    fn gen_inclusive_usize(&mut self, max_inclusive: usize) -> usize {
        match max_inclusive.checked_add(1) {
            Some(upper) => self.gen_range_usize(upper),
            None => usize::try_from(self.next_u64()).unwrap_or(0),
        }
    }

    fn one_in(&mut self, denominator: u64) -> bool {
        if denominator <= 1 {
            return true;
        }
        self.next_u64().is_multiple_of(denominator)
    }

    fn choose<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() {
            return None;
        }
        let index = self.gen_range_usize(items.len());
        items.get(index)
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

impl SamplingPlan {
    fn has_not_null_axiom(&self, table: &TableName, column: &ColumnName) -> bool {
        self.not_null_columns.get(table).is_some_and(|columns| columns.contains(column))
    }

    fn foreign_key_targets(
        &self,
        table: &TableName,
        column: &ColumnName,
    ) -> Option<&BTreeSet<ForeignKeyTarget>> {
        self.foreign_keys
            .get(table)
            .and_then(|columns| columns.get(column))
            .filter(|targets| !targets.is_empty())
    }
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
    is_valid: impl Fn(&BTreeMap<TableName, TableInstance>) -> bool,
) -> Vec<BTreeMap<TableName, TableInstance>> {
    if target_count == 0 {
        return Vec::new();
    }
    let mut accepted = Vec::new();
    let mut accepted_set = BTreeSet::new();

    let empty = empty_dataset(spec);
    let empty_included = is_valid(&empty);
    if empty_included {
        accepted_set.insert(empty.clone());
        accepted.push(empty);
    }
    if accepted.len() >= target_count {
        return accepted;
    }

    let plan = build_sampling_plan(spec, bound);
    let max_attempts = target_count.saturating_mul(ATTEMPTS_PER_TARGET);
    let mut rng = SplitMix64::new(seed);

    for _ in 0..max_attempts {
        if accepted.len() >= target_count {
            break;
        }
        let candidate = generate_dataset(spec, &plan, &mut rng);
        if accepted_set.contains(&candidate) {
            continue;
        }
        if is_valid(&candidate) {
            accepted_set.insert(candidate.clone());
            accepted.push(candidate);
        }
    }
    if let Some(rest) = accepted.get_mut(usize::from(empty_included)..) {
        rest.sort();
    }
    accepted
}

fn empty_dataset(spec: &CallSpec) -> BTreeMap<TableName, TableInstance> {
    spec.catalog
        .tables
        .iter()
        .map(|(table_name, schema)| {
            (
                table_name.clone(),
                TableInstance { columns: schema_column_names(schema), rows: Vec::new() },
            )
        })
        .collect()
}

fn schema_column_names(schema: &TableSchema) -> Vec<ColumnName> {
    schema.columns.iter().map(|column| column.name.clone()).collect()
}

fn build_sampling_plan(spec: &CallSpec, bound: usize) -> SamplingPlan {
    let mut not_null_columns: BTreeMap<TableName, BTreeSet<ColumnName>> = BTreeMap::new();
    let mut foreign_keys: ForeignKeys = BTreeMap::new();

    for axiom in &spec.axioms {
        match axiom.law().as_str() {
            "not_null" => {
                if let Some((table, column)) = not_null_hint(axiom) {
                    not_null_columns.entry(table).or_default().insert(column);
                }
            }
            "foreign_key" => {
                if let Some((child_table, child_column, target)) = foreign_key_hint(axiom) {
                    foreign_keys
                        .entry(child_table)
                        .or_default()
                        .entry(child_column)
                        .or_default()
                        .insert(target);
                }
            }
            _ => {}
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
    let Some(Value::Table(parent_name)) = axiom.get("parent_table") else {
        return None;
    };
    let Some(Value::Schema(parent_schema)) = axiom.get("parent_schema") else {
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

fn generate_dataset(
    spec: &CallSpec,
    plan: &SamplingPlan,
    rng: &mut SplitMix64,
) -> BTreeMap<TableName, TableInstance> {
    let mut generated = BTreeMap::new();
    for table_name in &plan.table_order {
        let Some(schema) = spec.catalog.table(table_name) else {
            continue;
        };
        let instance = generate_table_instance(table_name, schema, plan, &generated, rng);
        generated.insert(table_name.clone(), instance);
    }
    generated
}

fn generate_table_instance(
    table_name: &TableName,
    schema: &TableSchema,
    plan: &SamplingPlan,
    generated: &BTreeMap<TableName, TableInstance>,
    rng: &mut SplitMix64,
) -> TableInstance {
    let columns = schema_column_names(schema);
    let row_count = rng.gen_inclusive_usize(plan.bound);
    if row_count == 0 {
        return TableInstance { columns, rows: Vec::new() };
    }
    let Some(sources) = build_column_sources(table_name, schema, plan, generated) else {
        return TableInstance { columns, rows: Vec::new() };
    };
    let mut rows = Vec::with_capacity(row_count);
    for _ in 0..row_count {
        rows.push(generate_row(&sources, rng));
    }
    TableInstance { columns, rows }
}

fn build_column_sources(
    table_name: &TableName,
    schema: &TableSchema,
    plan: &SamplingPlan,
    generated: &BTreeMap<TableName, TableInstance>,
) -> Option<Vec<ColumnSource>> {
    let mut sources = Vec::with_capacity(schema.columns.len());
    for column in &schema.columns {
        sources.push(resolve_column_source(table_name, column, plan, generated)?);
    }
    Some(sources)
}

fn resolve_column_source(
    table: &TableName,
    column: &ColumnDef,
    plan: &SamplingPlan,
    generated: &BTreeMap<TableName, TableInstance>,
) -> Option<ColumnSource> {
    let nullable = column.nullable && !plan.has_not_null_axiom(table, &column.name);
    let Some(targets) = plan.foreign_key_targets(table, &column.name) else {
        return Some(ColumnSource::Unconstrained {
            ty: column.ty.sql,
            numeric_typmod: column.ty.typmod,
            nullable,
        });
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
    generated: &BTreeMap<TableName, TableInstance>,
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
    generated: &BTreeMap<TableName, TableInstance>,
) -> BTreeSet<CellValue> {
    let mut values = BTreeSet::new();
    let Some(parent_instance) = generated.get(&target.parent_table) else {
        return values;
    };
    let Some(col_idx) = parent_instance.column_index(&target.parent_column) else {
        return values;
    };
    for row in &parent_instance.rows {
        if let Some(cell) = row.cells.get(col_idx)
            && !cell.is_null()
        {
            values.insert(cell.clone());
        }
    }
    values
}

fn generate_row(sources: &[ColumnSource], rng: &mut SplitMix64) -> Row {
    Row { cells: sources.iter().map(|source| sample_cell(source, rng)).collect() }
}

fn sample_cell(source: &ColumnSource, rng: &mut SplitMix64) -> CellValue {
    match source {
        ColumnSource::AlwaysNull => CellValue::Null,
        ColumnSource::ForeignKeyPool { values, nullable } => {
            if *nullable && rng.one_in(NULL_DENOMINATOR) {
                return CellValue::Null;
            }
            rng.choose(values).cloned().unwrap_or(CellValue::Null)
        }
        ColumnSource::Unconstrained { ty, numeric_typmod, nullable } => {
            if *nullable && rng.one_in(NULL_DENOMINATOR) {
                return CellValue::Null;
            }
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

fn numeric_domain(numeric_typmod: Option<NumericTypmod>) -> Vec<CellValue> {
    NUMERIC_DOMAIN
        .iter()
        .filter_map(|text| Numeric::parse_output(text).ok())
        .map(CellValue::Numeric)
        .filter(|value| fits_column(value, numeric_typmod))
        .collect()
}

fn sample_unconstrained_value(
    ty: SqlType,
    numeric_typmod: Option<NumericTypmod>,
    rng: &mut SplitMix64,
) -> CellValue {
    match ty {
        SqlType::Int => CellValue::Int(rng.choose(&INT_DOMAIN).copied().unwrap_or(0)),
        SqlType::Bool => CellValue::Bool(rng.choose(&BOOL_DOMAIN).copied().unwrap_or(false)),
        SqlType::Text => {
            CellValue::Text(rng.choose(&TEXT_DOMAIN).copied().unwrap_or("a").to_owned())
        }
        SqlType::Date => {
            CellValue::Date(rng.choose(&date_pool()).copied().unwrap_or(Date::INFINITY))
        }
        SqlType::Timestamp => CellValue::Timestamp(sample_timestamp(rng)),
        SqlType::TimestampTz => CellValue::TimestampTz(sample_timestamp(rng)),
        SqlType::Numeric => {
            rng.choose(&numeric_domain(numeric_typmod)).cloned().unwrap_or(CellValue::Null)
        }
        SqlType::Opaque => {
            CellValue::Opaque(rng.choose(&OPAQUE_DOMAIN).copied().unwrap_or("v0").to_owned())
        }
    }
}

fn sample_timestamp(rng: &mut SplitMix64) -> Timestamp {
    rng.choose(&timestamp_pool()).copied().unwrap_or(Timestamp::INFINITY)
}
