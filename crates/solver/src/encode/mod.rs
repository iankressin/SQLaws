use std::collections::BTreeSet;

use sqlws_ir::{Catalog, ColumnDef, ColumnName, Date, SqlType, TableName, TableSchema, Timestamp};
use z3::ast::{Bool, Int};

use crate::domain::InputDomain;
use crate::sym::{Nullable, SymColMeta, SymInputs, SymRow, SymTable, SymVal};

mod numeric;

use numeric::{alloc_numeric, numeric_cell_domain};
pub(crate) use numeric::{
    decimal_refinement_constraints, output_magnitude_constraints, unconstrained_numeric_cells,
};

pub(crate) fn alloc_input_tables(
    catalog: &Catalog,
    bound: usize,
    domain: InputDomain,
) -> (SymInputs, Vec<Bool>) {
    let mut constraints = Vec::new();
    let mut tables = SymInputs::new();
    for (table_idx, (name, schema)) in catalog.tables.iter().enumerate() {
        let qualifier = name.qualifier();
        let col_meta = schema
            .columns
            .iter()
            .map(|col| SymColMeta {
                qualifier: Some(qualifier.clone()),
                name: col.name.clone(),
                ty: col.ty,
                numeric_typmod: col.numeric_typmod,
            })
            .collect();
        let tbl_prefix = table_prefix(table_idx, name);
        let rows: Vec<SymRow> = (0..bound)
            .map(|row_idx| alloc_row(&tbl_prefix, schema, row_idx, domain, &mut constraints))
            .collect();
        constraints.extend(prefix_packed_symmetry_constraints(&rows));
        tables.insert(
            name.clone(),
            SymTable { schema: col_meta, scopes: BTreeSet::from([qualifier]), rows },
        );
    }
    (tables, constraints)
}

fn table_prefix(table_idx: usize, table_name: &TableName) -> String {
    format!("t{table_idx}_{table_name}")
}

fn row_prefix(table_prefix: &str, row_idx: usize) -> String {
    format!("{table_prefix}__r{row_idx}")
}

fn column_prefix(row_prefix: &str, col_idx: usize, column: &ColumnName) -> String {
    format!("{row_prefix}__c{col_idx}_{column}")
}

fn prefix_packed_symmetry_constraints(rows: &[SymRow]) -> impl Iterator<Item = Bool> + '_ {
    rows.iter().zip(rows.iter().skip(1)).map(|(prev, next)| next.present.implies(&prev.present))
}

fn alloc_row(
    table_prefix: &str,
    schema: &TableSchema,
    row_idx: usize,
    domain: InputDomain,
    constraints: &mut Vec<Bool>,
) -> SymRow {
    let row_prefix = row_prefix(table_prefix, row_idx);
    let present = Bool::new_const(format!("{row_prefix}__present"));
    let mut vals = Vec::with_capacity(schema.columns.len());
    for (col_idx, col) in schema.columns.iter().enumerate() {
        let col_prefix = column_prefix(&row_prefix, col_idx, &col.name);
        let is_null = Bool::new_const(format!("{col_prefix}__null"));
        let val = alloc_value(col, is_null, &col_prefix);
        if !col.nullable {
            constraints.push(present.implies(val.is_null().not()));
        }
        constraints.extend(value_domain(&val, col, &col_prefix, domain));
        vals.push(val);
    }
    SymRow { present, vals }
}

fn alloc_value(col: &ColumnDef, is_null: Bool, col_prefix: &str) -> SymVal {
    let val_name = format!("{col_prefix}__val");
    match col.ty {
        SqlType::Int => SymVal::Int(Nullable { is_null, val: Int::new_const(val_name) }),
        SqlType::Bool => SymVal::Bool(Nullable { is_null, val: Bool::new_const(val_name) }),
        SqlType::Text => SymVal::Text(Nullable { is_null, val: Int::new_const(val_name) }),
        SqlType::Date => SymVal::Date(Nullable { is_null, val: Int::new_const(val_name) }),
        SqlType::Timestamp => {
            SymVal::Timestamp(Nullable { is_null, val: Int::new_const(val_name) })
        }
        SqlType::TimestampTz => {
            SymVal::TimestampTz(Nullable { is_null, val: Int::new_const(val_name) })
        }
        SqlType::Numeric => SymVal::Numeric(Nullable { is_null, val: alloc_numeric(col_prefix) }),
        SqlType::Opaque => SymVal::Opaque(Nullable { is_null, val: Int::new_const(val_name) }),
    }
}

fn value_domain(val: &SymVal, col: &ColumnDef, col_prefix: &str, domain: InputDomain) -> Vec<Bool> {
    let (sym, temporal) = match val {
        SymVal::Date(sym) => (sym, TemporalDomain::date()),
        SymVal::Timestamp(sym) | SymVal::TimestampTz(sym) => {
            (sym, TemporalDomain::timestamp(domain))
        }
        SymVal::Numeric(sym) => {
            let numeric_domain = domain.numeric_domain();
            return numeric_cell_domain(&sym.val, col_prefix, col.numeric_typmod, numeric_domain);
        }
        SymVal::Int(_) | SymVal::Bool(_) | SymVal::Text(_) | SymVal::Opaque(_) => {
            return Vec::new();
        }
    };
    vec![temporal.contains(&sym.val)]
}

struct TemporalDomain {
    neg_infinity: i64,
    min: i64,
    max: i64,
    infinity: i64,
}

impl TemporalDomain {
    fn date() -> Self {
        Self {
            neg_infinity: Date::NEG_INFINITY.days().into(),
            min: Date::MIN.days().into(),
            max: Date::MAX.days().into(),
            infinity: Date::INFINITY.days().into(),
        }
    }

    const fn timestamp(domain: InputDomain) -> Self {
        Self {
            neg_infinity: Timestamp::NEG_INFINITY.micros(),
            min: domain.finite_timestamp_min().micros(),
            max: domain.finite_timestamp_max().micros(),
            infinity: Timestamp::INFINITY.micros(),
        }
    }

    // PostgreSQL date and timestamp columns hold a value in the finite range or exactly one of
    // the special values '-infinity' and 'infinity', which sort below and above every finite value.
    fn contains(&self, val: &Int) -> Bool {
        let finite =
            Bool::and(&[&val.ge(Int::from_i64(self.min)), &val.le(Int::from_i64(self.max))]);
        let neg_infinity = val.eq(Int::from_i64(self.neg_infinity));
        let infinity = val.eq(Int::from_i64(self.infinity));
        Bool::or(&[&finite, &neg_infinity, &infinity])
    }
}

#[cfg(test)]
mod tests;
