use sqlws_ir::numeric::{MAX_FRACTIONAL_DIGITS, MAX_INTEGER_DIGITS};
use sqlws_ir::{Catalog, NumericTypmod, SqlType};
use z3::ast::{Ast, Bool, Int, Real};

use crate::domain::{DecimalRefinement, InputDomain, NumericDomain};
use crate::error::Result;
use crate::sym::{
    FractionalDigits, NumericKind, SHORT_FRACTIONAL_DIGITS, SymInputs, SymNumericVal, SymTable,
    lookup_table,
};
use crate::z3_ops::{pow10_int, real_zero};

use super::{column_prefix, row_prefix, table_prefix};

/// The variables of one cell. [`numeric_cell_domain`] holds it to the scale of `typmod`.
pub(super) fn alloc_numeric(
    col_prefix: &str,
    typmod: Option<NumericTypmod>,
    unconstrained_scale: Option<u16>,
) -> SymNumericVal {
    let scale = typmod.map(|typmod| typmod.scale().max(0).unsigned_abs()).or(unconstrained_scale);
    let digits = scale.map_or(FractionalDigits::UNCONSTRAINED, |scale| {
        FractionalDigits::at_most(u32::from(scale))
    });
    SymNumericVal {
        kind: Int::new_const(format!("{col_prefix}__kind")),
        finite: Real::new_const(format!("{col_prefix}__val")),
        scale: typmod.map(NumericTypmod::scale),
        digits,
    }
}

pub(super) fn numeric_cell_domain(
    cell: &SymNumericVal,
    col_prefix: &str,
    typmod: Option<NumericTypmod>,
    domain: NumericDomain,
) -> Vec<Bool> {
    let mut constraints = vec![canonical_special_values(cell)];
    match (domain, typmod) {
        (NumericDomain::Postgres, None) => constraints.push(any_kind(cell)),
        (NumericDomain::Postgres, Some(typmod)) => {
            // PostgreSQL: stores NaN in every numeric(p,s) column but rejects both infinities.
            let finite_or_nan =
                Bool::or(&[&cell.is_kind(NumericKind::Finite), &cell.is_kind(NumericKind::NaN)]);
            constraints.push(finite_or_nan);
            constraints.extend(decimal_grid(cell, col_prefix, typmod.precision(), typmod.scale()));
        }
        (NumericDomain::BoundedDecimal { max_precision, unconstrained_scale }, typmod) => {
            constraints.push(cell.is_kind(NumericKind::Finite));
            let (precision, scale) = match typmod {
                Some(typmod) => (typmod.precision().min(max_precision), typmod.scale()),
                None => (max_precision, i16::try_from(unconstrained_scale).unwrap_or(i16::MAX)),
            };
            constraints.extend(decimal_grid(cell, col_prefix, precision, scale));
        }
    }
    constraints
}

fn canonical_special_values(cell: &SymNumericVal) -> Bool {
    cell.is_kind(NumericKind::Finite).not().implies(cell.finite.eq(real_zero()))
}

fn any_kind(cell: &SymNumericVal) -> Bool {
    let lowest = NumericKind::NegInfinity.ast();
    let highest = NumericKind::NaN.ast();
    Bool::and(&[&cell.kind.ge(&lowest), &cell.kind.le(&highest)])
}

// PostgreSQL: numeric(p,s) stores exactly the values u * 10^-s for an integer u with |u| < 10^p;
// a negative scale s rounds to multiples of 10^-s.
fn decimal_grid(cell: &SymNumericVal, col_prefix: &str, precision: u16, scale: i16) -> [Bool; 2] {
    let unscaled = Int::new_const(format!("{col_prefix}__unscaled"));
    let max_unscaled = (pow10_int(u32::from(precision)) - Int::from_i64(1)).simplify();
    let within_precision =
        Bool::and(&[&unscaled.ge(max_unscaled.unary_minus()), &unscaled.le(&max_unscaled)]);
    let unscaled = Real::from_int(&unscaled);
    let shift = Real::from_int(&pow10_int(u32::from(scale.unsigned_abs())));
    let on_grid = if scale >= 0 {
        Real::mul(&[&cell.finite, &shift]).eq(&unscaled)
    } else {
        cell.finite.eq(Real::mul(&[&unscaled, &shift]))
    };
    [within_precision, on_grid]
}

pub(crate) fn unconstrained_numeric_cells<'a>(
    catalog: &Catalog,
    inputs: &'a SymInputs,
    domain: InputDomain,
) -> Result<Vec<(String, &'a SymNumericVal)>> {
    let mut cells = Vec::new();
    if domain.numeric_domain() != NumericDomain::Postgres {
        return Ok(cells);
    }
    for (table_idx, (table_name, schema)) in catalog.tables.iter().enumerate() {
        let sym_table = lookup_table(inputs, table_name)?;
        let tbl_prefix = table_prefix(table_idx, table_name);
        for (col_idx, col) in schema.columns.iter().enumerate() {
            if col.ty.sql != SqlType::Numeric || col.ty.typmod.is_some() {
                continue;
            }
            for (row_idx, row) in sym_table.rows.iter().enumerate() {
                let prefix = column_prefix(&row_prefix(&tbl_prefix, row_idx), col_idx, &col.name);
                cells.push((prefix, &row.val(col_idx)?.as_numeric()?.val));
            }
        }
    }
    Ok(cells)
}

pub(crate) fn short_decimal_constraints(cells: &[(String, &SymNumericVal)]) -> Vec<Bool> {
    let shift = Real::from_int(&pow10_int(SHORT_FRACTIONAL_DIGITS));
    let on_grid = |(prefix, cell): &(String, &SymNumericVal)| {
        let unscaled = Int::new_const(format!("{prefix}__short"));
        Real::mul(&[&cell.finite, &shift]).eq(Real::from_int(&unscaled))
    };
    cells.iter().map(on_grid).collect()
}

// PostgreSQL: unconstrained numeric holds at most 16383 fractional digits and fewer than 131072
// integer digits: every value it stores is u * 10^-16383 for an integer u, below 10^131072 in
// absolute value.
pub(crate) fn decimal_refinement_constraints(
    cells: &[(String, &SymNumericVal)],
    refinement: DecimalRefinement,
) -> Vec<Bool> {
    let shift = Real::from_int(&pow10_int(MAX_FRACTIONAL_DIGITS));
    let magnitude = match refinement {
        DecimalRefinement::Scale => None,
        DecimalRefinement::ScaleAndMagnitude => Some(magnitude_limit()),
    };
    let mut constraints = Vec::with_capacity(cells.len() * 2);
    for (prefix, cell) in cells {
        let unscaled = Int::new_const(format!("{prefix}__decimal"));
        constraints.push(Real::mul(&[&cell.finite, &shift]).eq(Real::from_int(&unscaled)));
        if let Some(limit) = &magnitude {
            constraints.push(within_magnitude(&cell.finite, &limit.unary_minus(), limit));
        }
    }
    constraints
}

pub(crate) fn output_magnitude_constraints(output: &SymTable) -> Result<Vec<Bool>> {
    let limit = magnitude_limit();
    let neg_limit = limit.unary_minus();
    let mut constraints = Vec::new();
    for (col_idx, meta) in output.schema.columns.iter().enumerate() {
        if meta.ty.sql != SqlType::Numeric {
            continue;
        }
        for row in &output.rows {
            let sym_num = row.val(col_idx)?.as_numeric()?;
            let active = Bool::and(&[&row.present, &sym_num.is_null.not()]);
            let within = within_magnitude(&sym_num.val.finite, &neg_limit, &limit);
            constraints.push(active.implies(&within));
        }
    }
    Ok(constraints)
}

fn magnitude_limit() -> Real {
    Real::from_int(&pow10_int(MAX_INTEGER_DIGITS))
}

fn within_magnitude(value: &Real, neg_limit: &Real, limit: &Real) -> Bool {
    Bool::and(&[&value.gt(neg_limit), &value.lt(limit)])
}
