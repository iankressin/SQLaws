use std::collections::BTreeMap;

use sqlws_ir::{ColumnRef, OutputSchema, SqlType, TableName};
use z3::ast::{Bool, Int};

use crate::error::{Result, SolverError};
use crate::z3_ops::{z3_or, z3_sum_ints};

mod numeric;

pub(crate) use numeric::{
    FractionalDigits, NumericKind, SHORT_FRACTIONAL_DIGITS, SymNumeric, SymNumericVal,
    numeric_literal_val, promote_int_to_numeric, rounding_limit, rounding_limit_domain,
    sum_numerics,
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

    pub(crate) fn map<U>(&self, f: impl FnOnce(&T) -> U) -> Nullable<U> {
        Nullable { is_null: self.is_null.clone(), val: f(&self.val) }
    }
}

impl SymInt {
    pub(crate) fn null() -> Self {
        Self { is_null: Bool::from_bool(true), val: Int::from_i64(0) }
    }

    pub(crate) fn ite(take: &Bool, new: &Self, old: &Self) -> Self {
        Self { is_null: take.ite(&new.is_null, &old.is_null), val: take.ite(&new.val, &old.val) }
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

    // SQL: 3-valued logic: NOT UNKNOWN evaluates to UNKNOWN.
    pub(crate) fn kleene_not(&self) -> Self {
        self.map(Bool::not)
    }

    // SQL: 3-valued logic: FALSE AND UNKNOWN is FALSE; TRUE AND UNKNOWN is UNKNOWN.
    pub(crate) fn kleene_and(&self, other: &Self) -> Self {
        let def_false = Bool::or(&[&self.is_false(), &other.is_false()]);
        let def_true = Bool::and(&[&self.is_true(), &other.is_true()]);
        let is_null = Bool::and(&[&def_false.not(), &def_true.not()]);
        Self { is_null, val: def_true }
    }

    // SQL: 3-valued logic: TRUE OR UNKNOWN is TRUE; FALSE OR UNKNOWN is UNKNOWN.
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
    pub(crate) fn ite(take: &Bool, new: &Self, old: &Self) -> Result<Self> {
        Ok(match (new, old) {
            (Self::Int(a), Self::Int(b)) => Self::Int(SymInt::ite(take, a, b)),
            (Self::Text(a), Self::Text(b)) => Self::Text(SymInt::ite(take, a, b)),
            (Self::Date(a), Self::Date(b)) => Self::Date(SymInt::ite(take, a, b)),
            (Self::Timestamp(a), Self::Timestamp(b)) => Self::Timestamp(SymInt::ite(take, a, b)),
            (Self::TimestampTz(a), Self::TimestampTz(b)) => {
                Self::TimestampTz(SymInt::ite(take, a, b))
            }
            (Self::Opaque(a), Self::Opaque(b)) => Self::Opaque(SymInt::ite(take, a, b)),
            (Self::Numeric(a), Self::Numeric(b)) => Self::Numeric(SymNumeric::ite(take, a, b)),
            (Self::Bool(a), Self::Bool(b)) => Self::Bool(SymBool {
                is_null: take.ite(&a.is_null, &b.is_null),
                val: take.ite(&a.val, &b.val),
            }),
            _ => return Err(new.type_mismatch(old)),
        })
    }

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
        self.parts().0
    }

    /// The same value where `keep` holds, otherwise NULL.
    pub(crate) fn null_unless(mut self, keep: &Bool) -> Self {
        let (Self::Int(Nullable { is_null, .. })
        | Self::Text(Nullable { is_null, .. })
        | Self::Date(Nullable { is_null, .. })
        | Self::Timestamp(Nullable { is_null, .. })
        | Self::TimestampTz(Nullable { is_null, .. })
        | Self::Opaque(Nullable { is_null, .. })
        | Self::Bool(Nullable { is_null, .. })
        | Self::Numeric(Nullable { is_null, .. })) = &mut self;
        *is_null = Bool::or(&[&*is_null, &keep.not()]);
        self
    }

    fn parts(&self) -> (&Bool, Z3Value<'_>) {
        match self {
            Self::Int(sym)
            | Self::Text(sym)
            | Self::Date(sym)
            | Self::Timestamp(sym)
            | Self::TimestampTz(sym)
            | Self::Opaque(sym) => (&sym.is_null, Z3Value::Int(&sym.val)),
            Self::Bool(sym) => (&sym.is_null, Z3Value::Bool(&sym.val)),
            Self::Numeric(sym) => (&sym.is_null, Z3Value::Numeric(&sym.val)),
        }
    }

    pub(crate) fn as_int(&self) -> Result<&SymInt> {
        let Self::Int(sym) = self else {
            return Err(self.unexpected_type("INT"));
        };
        Ok(sym)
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
        let Self::Numeric(sym) = self else {
            return Err(self.unexpected_type("NUMERIC"));
        };
        Ok(sym)
    }

    pub(crate) const fn is_numeric(&self) -> bool {
        matches!(self, Self::Numeric(_))
    }

    // PostgreSQL: implicitly casts an int operand to numeric when the other operand is numeric.
    pub(crate) fn to_numeric(&self) -> Result<SymNumeric> {
        if let Self::Int(sym) = self {
            return Ok(promote_int_to_numeric(sym));
        }
        let Self::Numeric(sym) = self else {
            return Err(self.unexpected_type("INT or NUMERIC"));
        };
        Ok(sym.clone())
    }

    pub(crate) fn as_bool(&self) -> Result<&SymBool> {
        let Self::Bool(sym) = self else {
            return Err(self.unexpected_type("BOOL"));
        };
        Ok(sym)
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

    fn vals_eq(&self, other: &Self) -> Result<Bool> {
        self.require_same_type(other)?;
        match (self.parts().1, other.parts().1) {
            (Z3Value::Int(l), Z3Value::Int(r)) => Ok(l.eq(r)),
            (Z3Value::Bool(l), Z3Value::Bool(r)) => Ok(l.eq(r)),
            (Z3Value::Numeric(l), Z3Value::Numeric(r)) => Ok(l.equals(r)),
            (Z3Value::Int(_), Z3Value::Bool(_) | Z3Value::Numeric(_))
            | (Z3Value::Bool(_), Z3Value::Int(_) | Z3Value::Numeric(_))
            | (Z3Value::Numeric(_), Z3Value::Int(_) | Z3Value::Bool(_)) => {
                Err(self.type_mismatch(other))
            }
        }
    }

    // SQL: 3-valued logic: comparing with NULL using = or != evaluates to UNKNOWN.
    pub(crate) fn sql_eq(&self, other: &Self) -> Result<SymBool> {
        let is_null = Bool::or(&[self.is_null(), other.is_null()]);
        Ok(SymBool { is_null, val: self.vals_eq(other)? })
    }

    // SQL: IS NOT DISTINCT FROM treats NULL as equal to NULL and yields 2-valued TRUE or FALSE.
    pub(crate) fn is_not_distinct_from(&self, other: &Self) -> Result<Bool> {
        let vals_eq = self.vals_eq(other)?;
        let (l_null, r_null) = (self.is_null(), other.is_null());
        let both_null = Bool::and(&[l_null, r_null]);
        let both_present_and_eq = Bool::and(&[&l_null.not(), &r_null.not(), &vals_eq]);
        Ok(Bool::or(&[&both_null, &both_present_and_eq]))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SymRow {
    pub(crate) present: Bool,
    pub(crate) vals: Vec<SymVal>,
}

impl SymRow {
    pub(crate) fn val(&self, idx: usize) -> Result<&SymVal> {
        val_at(&self.vals, idx)
    }
}

pub(crate) fn val_at(vals: &[SymVal], idx: usize) -> Result<&SymVal> {
    vals.get(idx).ok_or_else(|| {
        SolverError::invariant(format!(
            "column index {idx} out of bounds for row with {} columns",
            vals.len()
        ))
    })
}

#[derive(Clone, Debug)]
pub(crate) struct SymTable {
    pub(crate) schema: OutputSchema,
    pub(crate) rows: Vec<SymRow>,
}

impl SymTable {
    pub(crate) fn resolve(&self, col_ref: &ColumnRef) -> Result<usize> {
        Ok(self.schema.position(col_ref)?)
    }
}

pub(crate) type SymInputs = BTreeMap<TableName, SymTable>;

pub(crate) fn lookup_table<'a>(inputs: &'a SymInputs, table: &TableName) -> Result<&'a SymTable> {
    inputs.get(table).ok_or_else(|| SolverError::invariant(format!("unknown table `{table}`")))
}

// SQL: SUM ignores NULLs and returns NULL over zero non-NULL rows; val holds COALESCE(SUM(col), 0).
/// Sums the values whose flag holds. A flagged value must not be NULL; the sum is NULL when no
/// flag holds.
pub(crate) fn sum_ints<'a>(
    counted: impl IntoIterator<Item = (&'a SymVal, &'a Bool)>,
) -> Result<SymInt> {
    let zero = Int::from_i64(0);
    let (mut flags, mut terms) = (Vec::new(), Vec::new());
    for (value, flag) in counted {
        terms.push(flag.ite(&value.as_int()?.val, &zero));
        flags.push(flag.clone());
    }
    Ok(SymInt { is_null: z3_or(&flags).not(), val: z3_sum_ints(&terms) })
}

#[cfg(test)]
mod tests;
