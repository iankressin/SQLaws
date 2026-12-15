use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{ColumnName, ColumnRef, NumericTypmod, SqlType, TableName, TableQualifier};
use z3::ast::{Bool, Int};

use crate::error::{Result, SolverError};
use crate::z3_ops::{z3_or, z3_sum_ints};

mod numeric;

pub(crate) use numeric::{
    NumericKind, SymNumeric, SymNumericVal, numeric_literal_val, promote_int_to_numeric,
    sum_numeric_column,
};

#[derive(Clone, Debug)]
pub(crate) struct Nullable<T> {
    pub(crate) is_null: Bool,
    pub(crate) val: T,
}

pub(crate) type SymInt = Nullable<Int>;
pub(crate) type SymBool = Nullable<Bool>;

impl<T> Nullable<T> {
    pub(crate) fn non_null(val: T) -> Self {
        Self { is_null: Bool::from_bool(false), val }
    }
}

impl SymInt {
    pub(crate) fn null() -> Self {
        Self { is_null: Bool::from_bool(true), val: Int::from_i64(0) }
    }
}

impl SymBool {
    pub(crate) fn null() -> Self {
        Self { is_null: Bool::from_bool(true), val: Bool::from_bool(false) }
    }

    pub(crate) fn is_true(&self) -> Bool {
        Bool::and(&[&self.is_null.not(), &self.val])
    }

    pub(crate) fn is_false(&self) -> Bool {
        Bool::and(&[&self.is_null.not(), &self.val.not()])
    }

    // SQL 3-valued logic: NOT UNKNOWN evaluates to UNKNOWN.
    pub(crate) fn kleene_not(&self) -> Self {
        Self { is_null: self.is_null.clone(), val: self.val.not() }
    }

    // SQL 3-valued logic: FALSE AND UNKNOWN is FALSE; TRUE AND UNKNOWN is UNKNOWN.
    pub(crate) fn kleene_and(&self, other: &Self) -> Self {
        let def_false = Bool::or(&[&self.is_false(), &other.is_false()]);
        let def_true = Bool::and(&[&self.is_true(), &other.is_true()]);
        let is_null = Bool::and(&[&def_false.not(), &def_true.not()]);
        Self { is_null, val: def_true }
    }

    // SQL 3-valued logic: TRUE OR UNKNOWN is TRUE; FALSE OR UNKNOWN is UNKNOWN.
    pub(crate) fn kleene_or(&self, other: &Self) -> Self {
        let def_true = Bool::or(&[&self.is_true(), &other.is_true()]);
        let def_false = Bool::and(&[&self.is_false(), &other.is_false()]);
        let is_null = Bool::and(&[&def_true.not(), &def_false.not()]);
        Self { is_null, val: def_true }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum SymVal {
    Int(SymInt),
    Bool(SymBool),
    Text(SymInt),
    Date(SymInt),
    Timestamp(SymInt),
    TimestampTz(SymInt),
    Numeric(SymNumeric),
    Opaque(SymInt),
}

enum Z3Value<'a> {
    Int(&'a Int),
    Bool(&'a Bool),
    Numeric(&'a SymNumericVal),
}

impl SymVal {
    pub(crate) fn null_of_type(ty: SqlType) -> Self {
        match ty {
            SqlType::Int => Self::Int(SymInt::null()),
            SqlType::Bool => Self::Bool(SymBool::null()),
            SqlType::Text => Self::Text(SymInt::null()),
            SqlType::Date => Self::Date(SymInt::null()),
            SqlType::Timestamp => Self::Timestamp(SymInt::null()),
            SqlType::TimestampTz => Self::TimestampTz(SymInt::null()),
            SqlType::Numeric => Self::Numeric(SymNumeric::null()),
            SqlType::Opaque => Self::Opaque(SymInt::null()),
        }
    }

    pub(crate) fn sql_type(&self) -> SqlType {
        match self {
            Self::Int(_) => SqlType::Int,
            Self::Bool(_) => SqlType::Bool,
            Self::Text(_) => SqlType::Text,
            Self::Date(_) => SqlType::Date,
            Self::Timestamp(_) => SqlType::Timestamp,
            Self::TimestampTz(_) => SqlType::TimestampTz,
            Self::Numeric(_) => SqlType::Numeric,
            Self::Opaque(_) => SqlType::Opaque,
        }
    }

    pub(crate) fn is_null(&self) -> &Bool {
        match self {
            Self::Int(sym)
            | Self::Text(sym)
            | Self::Date(sym)
            | Self::Timestamp(sym)
            | Self::TimestampTz(sym)
            | Self::Opaque(sym) => &sym.is_null,
            Self::Bool(sym) => &sym.is_null,
            Self::Numeric(sym) => &sym.is_null,
        }
    }

    fn z3_value(&self) -> Z3Value<'_> {
        match self {
            Self::Int(sym)
            | Self::Text(sym)
            | Self::Date(sym)
            | Self::Timestamp(sym)
            | Self::TimestampTz(sym)
            | Self::Opaque(sym) => Z3Value::Int(&sym.val),
            Self::Bool(sym) => Z3Value::Bool(&sym.val),
            Self::Numeric(sym) => Z3Value::Numeric(&sym.val),
        }
    }

    pub(crate) fn as_int(&self) -> Result<&SymInt> {
        match self {
            Self::Int(sym) => Ok(sym),
            Self::Bool(_)
            | Self::Text(_)
            | Self::Date(_)
            | Self::Timestamp(_)
            | Self::TimestampTz(_)
            | Self::Numeric(_)
            | Self::Opaque(_) => Err(self.unexpected_type("INT")),
        }
    }

    pub(crate) fn as_text(&self) -> Result<&SymInt> {
        let Self::Text(sym) = self else {
            return Err(self.unexpected_type("TEXT"));
        };
        Ok(sym)
    }

    pub(crate) fn as_int_orderable(&self) -> Result<&SymInt> {
        match self {
            Self::Int(sym) | Self::Date(sym) | Self::Timestamp(sym) | Self::TimestampTz(sym) => {
                Ok(sym)
            }
            Self::Bool(_) | Self::Text(_) | Self::Numeric(_) | Self::Opaque(_) => {
                Err(self.unexpected_type("integer-encoded orderable"))
            }
        }
    }

    pub(crate) fn as_numeric(&self) -> Result<&SymNumeric> {
        match self {
            Self::Numeric(sym) => Ok(sym),
            Self::Int(_)
            | Self::Bool(_)
            | Self::Text(_)
            | Self::Date(_)
            | Self::Timestamp(_)
            | Self::TimestampTz(_)
            | Self::Opaque(_) => Err(self.unexpected_type("NUMERIC")),
        }
    }

    pub(crate) const fn is_numeric(&self) -> bool {
        match self {
            Self::Numeric(_) => true,
            Self::Int(_)
            | Self::Bool(_)
            | Self::Text(_)
            | Self::Date(_)
            | Self::Timestamp(_)
            | Self::TimestampTz(_)
            | Self::Opaque(_) => false,
        }
    }

    // PostgreSQL implicitly casts an int operand to numeric when the other operand is numeric.
    pub(crate) fn to_numeric(&self) -> Result<SymNumeric> {
        match self {
            Self::Numeric(sym) => Ok(sym.clone()),
            Self::Int(sym) => Ok(promote_int_to_numeric(sym)),
            Self::Bool(_)
            | Self::Text(_)
            | Self::Date(_)
            | Self::Timestamp(_)
            | Self::TimestampTz(_)
            | Self::Opaque(_) => Err(self.unexpected_type("INT or NUMERIC")),
        }
    }

    pub(crate) fn as_bool(&self) -> Result<&SymBool> {
        match self {
            Self::Bool(sym) => Ok(sym),
            Self::Int(_)
            | Self::Text(_)
            | Self::Date(_)
            | Self::Timestamp(_)
            | Self::TimestampTz(_)
            | Self::Numeric(_)
            | Self::Opaque(_) => Err(self.unexpected_type("BOOL")),
        }
    }

    fn unexpected_type(&self, expected: &str) -> SolverError {
        SolverError::invariant(format!("expected {expected} value, found {}", self.sql_type()))
    }

    pub(crate) fn require_same_type(&self, other: &Self) -> Result<()> {
        if self.sql_type() == other.sql_type() {
            return Ok(());
        }
        Err(self.type_mismatch(other))
    }

    fn type_mismatch(&self, other: &Self) -> SolverError {
        SolverError::invariant(format!(
            "cannot compare {} with {}",
            self.sql_type(),
            other.sql_type()
        ))
    }

    fn eq_parts<'a>(&'a self, other: &'a Self) -> Result<(&'a Bool, &'a Bool, Bool)> {
        self.require_same_type(other)?;
        let vals_eq = match (self.z3_value(), other.z3_value()) {
            (Z3Value::Int(l), Z3Value::Int(r)) => l.eq(r),
            (Z3Value::Bool(l), Z3Value::Bool(r)) => l.eq(r),
            (Z3Value::Numeric(l), Z3Value::Numeric(r)) => l.equals(r),
            (Z3Value::Int(_), Z3Value::Bool(_) | Z3Value::Numeric(_))
            | (Z3Value::Bool(_), Z3Value::Int(_) | Z3Value::Numeric(_))
            | (Z3Value::Numeric(_), Z3Value::Int(_) | Z3Value::Bool(_)) => {
                return Err(self.type_mismatch(other));
            }
        };
        Ok((self.is_null(), other.is_null(), vals_eq))
    }

    // SQL 3-valued logic: comparing with NULL using = or != evaluates to UNKNOWN.
    pub(crate) fn sql_eq(&self, other: &Self) -> Result<SymBool> {
        let is_null = Bool::or(&[self.is_null(), other.is_null()]);
        let (_, _, vals_eq) = self.eq_parts(other)?;
        Ok(SymBool { is_null, val: vals_eq })
    }

    // SQL IS NOT DISTINCT FROM treats NULL as equal to NULL and yields 2-valued TRUE or FALSE.
    pub(crate) fn is_not_distinct_from(&self, other: &Self) -> Result<Bool> {
        let (l_null, r_null, vals_eq) = self.eq_parts(other)?;
        let both_null = Bool::and(&[l_null, r_null]);
        let both_present_and_eq = Bool::and(&[&l_null.not(), &r_null.not(), &vals_eq]);
        Ok(Bool::or(&[&both_null, &both_present_and_eq]))
    }

    #[cfg(test)]
    pub(crate) fn eq_non_null(&self, other: &Self) -> Result<Bool> {
        let (l_null, r_null, vals_eq) = self.eq_parts(other)?;
        Ok(Bool::and(&[&l_null.not(), &r_null.not(), &vals_eq]))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SymColMeta {
    pub(crate) qualifier: Option<TableQualifier>,
    pub(crate) name: ColumnName,
    pub(crate) ty: SqlType,
    pub(crate) numeric_typmod: Option<NumericTypmod>,
}

#[derive(Clone, Debug)]
pub(crate) struct SymRow {
    pub(crate) present: Bool,
    pub(crate) vals: Vec<SymVal>,
}

impl SymRow {
    pub(crate) fn val(&self, idx: usize) -> Result<&SymVal> {
        self.vals.get(idx).ok_or_else(|| {
            SolverError::invariant(format!(
                "column index {idx} out of bounds for row with {} columns",
                self.vals.len()
            ))
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SymTable {
    pub(crate) schema: Vec<SymColMeta>,
    pub(crate) scopes: BTreeSet<TableQualifier>,
    pub(crate) rows: Vec<SymRow>,
}

impl SymTable {
    pub(crate) fn visible_scopes(&self) -> BTreeSet<TableQualifier> {
        visible_scopes(&self.schema, &self.scopes)
    }

    pub(crate) fn resolve(&self, col_ref: &ColumnRef) -> Result<usize> {
        resolve_in_schema(&self.schema, &self.scopes, col_ref)
    }
}

pub(crate) fn visible_scopes(
    schema: &[SymColMeta],
    scopes: &BTreeSet<TableQualifier>,
) -> BTreeSet<TableQualifier> {
    let mut visible = scopes.clone();
    visible.extend(schema.iter().filter_map(|meta| meta.qualifier.clone()));
    visible
}

pub(crate) fn resolve_in_schema(
    schema: &[SymColMeta],
    scopes: &BTreeSet<TableQualifier>,
    col_ref: &ColumnRef,
) -> Result<usize> {
    if let Some(table) = &col_ref.table {
        // PostgreSQL resolves a qualified table reference before looking up the column name,
        // so `orders.only_s1` is ambiguous whenever both `s1.orders` and `s2.orders` are in scope.
        let visible = visible_scopes(schema, scopes);
        let mut matching_scopes = visible.iter().filter(|scope| table.matches_scope(scope));
        let Some(first_scope) = matching_scopes.next() else {
            return Err(SolverError::invariant(format!("unknown column `{col_ref}`")));
        };
        if matching_scopes.any(|scope| scope != first_scope) {
            return Err(SolverError::invariant(format!(
                "ambiguous table reference `{}`",
                table.name()
            )));
        }
    }
    let mut matches = schema
        .iter()
        .enumerate()
        .filter(|(_, meta)| col_ref.matches(meta.qualifier.as_ref(), &meta.name))
        .map(|(idx, _)| idx);
    let Some(first) = matches.next() else {
        return Err(SolverError::invariant(format!("unknown column `{col_ref}`")));
    };
    if matches.next().is_some() {
        return Err(SolverError::invariant(format!("ambiguous column `{}`", col_ref.column)));
    }
    Ok(first)
}

pub(crate) type SymInputs = BTreeMap<TableName, SymTable>;

pub(crate) fn lookup_table<'a>(inputs: &'a SymInputs, table: &TableName) -> Result<&'a SymTable> {
    inputs.get(table).ok_or_else(|| SolverError::invariant(format!("unknown table `{table}`")))
}

// SQL SUM ignores NULLs and returns NULL over zero non-NULL rows; val holds COALESCE(SUM(col), 0).
pub(crate) fn sum_int_column<'a>(
    entries: impl IntoIterator<Item = (&'a SymRow, &'a Bool)>,
    col_idx: usize,
) -> Result<SymInt> {
    let zero = Int::from_i64(0);
    let (mut actives, mut terms) = (Vec::new(), Vec::new());
    for (row, member) in entries {
        let sym_int = row.val(col_idx)?.as_int()?;
        let active = Bool::and(&[member, &sym_int.is_null.not()]);
        terms.push(active.ite(&sym_int.val, &zero));
        actives.push(active);
    }
    Ok(SymInt { is_null: z3_or(&actives).not(), val: z3_sum_ints(&terms) })
}

#[cfg(test)]
mod tests;
