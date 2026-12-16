use sqlws_ir::Numeric;
use z3::ast::{Bool, Int, Real};

use crate::error::{Result, SolverError};
use crate::z3_ops::{real_zero, z3_or, z3_sum_reals};

use super::{Nullable, SymInt, SymVal};

// PostgreSQL numeric values are -Infinity, a finite decimal, Infinity or NaN, ordered in that
// sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NumericKind {
    NegInfinity,
    Finite,
    Infinity,
    NaN,
}

impl NumericKind {
    const ALL: [Self; 4] = [Self::NegInfinity, Self::Finite, Self::Infinity, Self::NaN];

    pub(crate) const fn code(self) -> i64 {
        match self {
            Self::NegInfinity => 0,
            Self::Finite => 1,
            Self::Infinity => 2,
            Self::NaN => 3,
        }
    }

    pub(crate) fn from_code(code: i128) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| i128::from(kind.code()) == code)
    }

    pub(crate) fn ast(self) -> Int {
        Int::from_i64(self.code())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SymNumericVal {
    pub(crate) kind: Int,
    pub(crate) finite: Real,
}

pub(crate) type SymNumeric = Nullable<SymNumericVal>;

impl SymNumeric {
    pub(crate) fn null() -> Self {
        Self { is_null: Bool::from_bool(true), val: SymNumericVal::finite(real_zero()) }
    }

    /// `new` where `take` holds and `old` elsewhere.
    pub(crate) fn ite(take: &Bool, new: &Self, old: &Self) -> Self {
        let is_null = take.ite(&new.is_null, &old.is_null);
        let kind = take.ite(&new.val.kind, &old.val.kind);
        let finite = take.ite(&new.val.finite, &old.val.finite);
        Self { is_null, val: SymNumericVal { kind, finite } }
    }
}

impl SymNumericVal {
    pub(crate) fn special(kind: NumericKind) -> Self {
        Self { kind: kind.ast(), finite: real_zero() }
    }

    pub(crate) fn finite(value: Real) -> Self {
        Self { kind: NumericKind::Finite.ast(), finite: value }
    }

    fn with_kind(kind: Int, finite_sum: &Real) -> Self {
        let finite = kind.eq(NumericKind::Finite.ast()).ite(finite_sum, &real_zero());
        Self { kind, finite }
    }

    pub(crate) fn is_kind(&self, kind: NumericKind) -> Bool {
        self.kind.eq(kind.ast())
    }

    // PostgreSQL numeric equality compares values: NaN = NaN, Infinity = Infinity and 1.0 = 1.00.
    pub(crate) fn equals(&self, other: &Self) -> Bool {
        Bool::and(&[&self.kind.eq(&other.kind), &self.finite.eq(&other.finite)])
    }

    // PostgreSQL negation swaps -Infinity and Infinity and leaves NaN unchanged.
    pub(crate) fn negate(&self) -> Self {
        let swapped = Int::from_i64(NumericKind::NegInfinity.code() + NumericKind::Infinity.code())
            - &self.kind;
        let kind = self.is_kind(NumericKind::NaN).ite(&NumericKind::NaN.ast(), &swapped);
        Self { kind, finite: self.finite.unary_minus() }
    }

    // PostgreSQL numeric addition is NaN if either side is NaN or the sides are opposite
    // infinities, an infinity if either side is one, and the exact sum otherwise.
    pub(crate) fn add(&self, other: &Self) -> Self {
        let either = |kind| Bool::or(&[&self.is_kind(kind), &other.is_kind(kind)]);
        let both = |left, right| Bool::and(&[&self.is_kind(left), &other.is_kind(right)]);
        let opposite_infinities = Bool::or(&[
            &both(NumericKind::NegInfinity, NumericKind::Infinity),
            &both(NumericKind::Infinity, NumericKind::NegInfinity),
        ]);
        let is_nan = Bool::or(&[&either(NumericKind::NaN), &opposite_infinities]);
        let kind = kind_by_precedence(
            &is_nan,
            &either(NumericKind::Infinity),
            &either(NumericKind::NegInfinity),
        );
        Self::with_kind(kind, &Real::add(&[&self.finite, &other.finite]))
    }

    // PostgreSQL numeric subtraction adds the negated right operand.
    pub(crate) fn sub(&self, other: &Self) -> Self {
        self.add(&other.negate())
    }
}

fn kind_by_precedence(is_nan: &Bool, has_infinity: &Bool, has_neg_infinity: &Bool) -> Int {
    let infinite_or_finite =
        has_neg_infinity.ite(&NumericKind::NegInfinity.ast(), &NumericKind::Finite.ast());
    let signed = has_infinity.ite(&NumericKind::Infinity.ast(), &infinite_or_finite);
    is_nan.ite(&NumericKind::NaN.ast(), &signed)
}

// PostgreSQL casts int to numeric exactly.
pub(crate) fn promote_int_to_numeric(value: &SymInt) -> SymNumeric {
    value.map(|int| SymNumericVal::finite(Real::from_int(int)))
}

pub(crate) fn numeric_literal_val(value: &Numeric) -> Result<SymNumericVal> {
    match value {
        Numeric::NegInfinity => Ok(SymNumericVal::special(NumericKind::NegInfinity)),
        Numeric::Finite(decimal) => {
            let (numerator, denominator) = decimal.to_rational_parts();
            let exact = Real::from_rational_str(&numerator, &denominator).ok_or_else(|| {
                SolverError::invariant(format!("numeric literal {decimal} is not a Z3 rational"))
            })?;
            Ok(SymNumericVal::finite(exact))
        }
        Numeric::Infinity => Ok(SymNumericVal::special(NumericKind::Infinity)),
        Numeric::NaN => Ok(SymNumericVal::special(NumericKind::NaN)),
    }
}

#[derive(Default)]
struct NumericSumTerms {
    actives: Vec<Bool>,
    nans: Vec<Bool>,
    infinities: Vec<Bool>,
    neg_infinities: Vec<Bool>,
    finites: Vec<Real>,
}

impl NumericSumTerms {
    fn push(&mut self, active: Bool, cell: &SymNumericVal) {
        let active_kind = |kind| Bool::and(&[&active, &cell.is_kind(kind)]);
        self.nans.push(active_kind(NumericKind::NaN));
        self.infinities.push(active_kind(NumericKind::Infinity));
        self.neg_infinities.push(active_kind(NumericKind::NegInfinity));
        self.finites.push(active.ite(&cell.finite, &real_zero()));
        self.actives.push(active);
    }

    // SQL SUM ignores NULLs and returns NULL over zero non-NULL rows; val holds
    // COALESCE(SUM(col), 0). PostgreSQL's numeric SUM is NaN if any input is NaN or both
    // infinities appear, an infinity if only that infinity appears, and the exact sum otherwise.
    fn total(&self) -> SymNumeric {
        let (has_infinity, has_neg_infinity) =
            (z3_or(&self.infinities), z3_or(&self.neg_infinities));
        let opposite_infinities = Bool::and(&[&has_infinity, &has_neg_infinity]);
        let is_nan = Bool::or(&[&z3_or(&self.nans), &opposite_infinities]);
        let kind = kind_by_precedence(&is_nan, &has_infinity, &has_neg_infinity);
        SymNumeric {
            is_null: z3_or(&self.actives).not(),
            val: SymNumericVal::with_kind(kind, &z3_sum_reals(&self.finites)),
        }
    }
}

/// Sums the values whose flag holds, like [`super::sum_ints`].
pub(crate) fn sum_numerics<'a>(
    counted: impl IntoIterator<Item = (&'a SymVal, &'a Bool)>,
) -> Result<SymNumeric> {
    let mut terms = NumericSumTerms::default();
    for (value, flag) in counted {
        terms.push(flag.clone(), &value.as_numeric()?.val);
    }
    Ok(terms.total())
}

#[cfg(test)]
mod tests;
