use sqlws_ir::numeric::MAX_FRACTIONAL_DIGITS;
use sqlws_ir::{Numeric, NumericTypmod};
use z3::ast::{Ast, Bool, Int, Real};
use z3::{FuncDecl, Sort};

use crate::error::{Result, SolverError};
use crate::z3_ops::{pow10_int, real_zero, z3_or, z3_sum_reals};

use super::{Nullable, SymInt, SymVal};

// PostgreSQL: numeric values are -Infinity, a finite decimal, Infinity or NaN, ordered in that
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

/// The fractional digits an unconstrained `numeric` input keeps while the engine looks for a
/// counterexample in which no product rounds.
pub(crate) const SHORT_FRACTIONAL_DIGITS: u32 = 30;

/// Upper bounds on the fractional digits of a finite value.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct FractionalDigits {
    stored: u32,
    short: u32,
}

impl FractionalDigits {
    /// Any value `PostgreSQL` stores, or [`SHORT_FRACTIONAL_DIGITS`] in the short search.
    pub(crate) const UNCONSTRAINED: Self =
        Self { stored: MAX_FRACTIONAL_DIGITS, short: SHORT_FRACTIONAL_DIGITS };

    pub(crate) const fn at_most(digits: u32) -> Self {
        Self { stored: digits, short: digits }
    }

    /// The digits of a value that fits `scale`, or of any value if no scale is known.
    fn of_scale(scale: Option<i16>) -> Self {
        scale.map_or(Self::UNCONSTRAINED, |scale| Self::at_most(scale.max(0).unsigned_abs().into()))
    }

    fn widest(self, other: Self) -> Self {
        Self { stored: self.stored.max(other.stored), short: self.short.max(other.short) }
    }

    const fn of_product(self, other: Self) -> Self {
        Self {
            stored: self.stored.saturating_add(other.stored),
            short: self.short.saturating_add(other.short),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SymNumericVal {
    pub(crate) kind: Int,
    pub(crate) finite: Real,
    /// A scale that `finite` never exceeds: it is a whole number of units of 10^-scale. `None`
    /// if no such scale is known. Code that replaces `finite` must replace this too.
    pub(crate) scale: Option<i16>,
    pub(crate) digits: FractionalDigits,
}

pub(crate) type SymNumeric = Nullable<SymNumericVal>;

impl SymNumeric {
    pub(crate) fn null() -> Self {
        Self { is_null: Bool::from_bool(true), val: SymNumericVal::special(NumericKind::Finite) }
    }

    pub(crate) fn ite(take: &Bool, new: &Self, old: &Self) -> Self {
        let is_null = take.ite(&new.is_null, &old.is_null);
        let kind = take.ite(&new.val.kind, &old.val.kind);
        let finite = take.ite(&new.val.finite, &old.val.finite);
        let scale = common_scale([new.val.scale, old.val.scale]);
        let digits = new.val.digits.widest(old.val.digits);
        Self { is_null, val: SymNumericVal { kind, finite, scale, digits } }
    }
}

impl SymNumericVal {
    /// The value of `kind` with the payload zero.
    pub(crate) fn special(kind: NumericKind) -> Self {
        let digits = FractionalDigits::default();
        Self { kind: kind.ast(), finite: real_zero(), scale: Some(0), digits }
    }

    pub(crate) fn finite(value: Real, scale: Option<i16>) -> Self {
        let digits = FractionalDigits::of_scale(scale);
        Self { kind: NumericKind::Finite.ast(), finite: value, scale, digits }
    }

    fn with_kind(
        kind: Int,
        finite_sum: &Real,
        scale: Option<i16>,
        digits: FractionalDigits,
    ) -> Self {
        let finite = kind.eq(NumericKind::Finite.ast()).ite(finite_sum, &real_zero());
        Self { kind, finite, scale, digits }
    }

    pub(crate) fn is_kind(&self, kind: NumericKind) -> Bool {
        self.kind.eq(kind.ast())
    }

    // PostgreSQL: numeric equality compares values: NaN = NaN, Infinity = Infinity and 1.0 = 1.00.
    pub(crate) fn equals(&self, other: &Self) -> Bool {
        Bool::and(&[&self.kind.eq(&other.kind), &self.finite.eq(&other.finite)])
    }

    // PostgreSQL: negation swaps -Infinity and Infinity and leaves NaN unchanged.
    pub(crate) fn negate(&self) -> Self {
        let swapped = Int::from_i64(NumericKind::NegInfinity.code() + NumericKind::Infinity.code())
            - &self.kind;
        let kind = self.is_kind(NumericKind::NaN).ite(&NumericKind::NaN.ast(), &swapped);
        Self { kind, finite: self.finite.unary_minus(), scale: self.scale, digits: self.digits }
    }

    // PostgreSQL: numeric addition is NaN if either side is NaN or the sides are opposite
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
        let scale = common_scale([self.scale, other.scale]);
        let digits = self.digits.widest(other.digits);
        Self::with_kind(kind, &Real::add(&[&self.finite, &other.finite]), scale, digits)
    }

    // PostgreSQL: numeric subtraction adds the negated right operand.
    pub(crate) fn sub(&self, other: &Self) -> Self {
        self.add(&other.negate())
    }

    // PostgreSQL: numeric multiplication is NaN if either side is NaN or an infinity meets zero,
    // an infinity with the sign of the product if either side is one, and otherwise the exact
    // product rounded to 16383 fractional digits.
    pub(crate) fn mul(&self, other: &Self) -> Result<Self> {
        let either = |test: fn(&Self) -> Bool| Bool::or(&[&test(self), &test(other)]);
        let infinite = either(Self::is_infinite);
        let is_nan = Bool::or(&[
            &either(|side| side.is_kind(NumericKind::NaN)),
            &Bool::and(&[&infinite, &either(Self::is_zero)]),
        ]);
        let same_sign = self.is_positive().eq(other.is_positive());
        let kind = kind_by_precedence(
            &is_nan,
            &Bool::and(&[&infinite, &same_sign]),
            &Bool::and(&[&infinite, &same_sign.not()]),
        );
        let exact = Real::mul(&[&self.finite, &other.finite]);
        let digits = self.digits.of_product(other.digits);
        if digits.short > MAX_FRACTIONAL_DIGITS {
            return Err(SolverError::Inconclusive {
                reason: format!(
                    "a numeric product can need more than {MAX_FRACTIONAL_DIGITS} fractional digits"
                ),
            });
        }
        if digits.stored <= MAX_FRACTIONAL_DIGITS {
            let scale =
                self.scale.zip(other.scale).and_then(|(left, right)| left.checked_add(right));
            return Ok(Self { kind, finite: exact, scale, digits });
        }
        let digits = FractionalDigits { stored: MAX_FRACTIONAL_DIGITS, ..digits };
        Ok(Self { kind, finite: rounded_product(&exact)?, scale: None, digits })
    }

    fn is_infinite(&self) -> Bool {
        Bool::or(&[&self.is_kind(NumericKind::Infinity), &self.is_kind(NumericKind::NegInfinity)])
    }

    fn is_zero(&self) -> Bool {
        Bool::and(&[&self.is_kind(NumericKind::Finite), &self.finite.eq(real_zero())])
    }

    fn is_positive(&self) -> Bool {
        Bool::or(&[&self.is_kind(NumericKind::Infinity), &self.finite.gt(real_zero())])
    }

    // PostgreSQL: a cast to an integer rounds to a whole number and raises an error for NaN and the
    // infinities, which give zero here.
    pub(crate) fn round_to_int(&self) -> Int {
        if self.fits_scale(0) { self.finite.to_int() } else { half_away_from_zero(&self.finite) }
    }

    pub(crate) fn int_cast_raises(&self) -> Bool {
        self.is_kind(NumericKind::Finite).not()
    }

    // PostgreSQL: a cast to numeric(p,s) rounds to s fractional digits and keeps NaN. It raises an
    // error for an infinity and for a rounded value of 10^(p-s) or more, which give zero here.
    pub(crate) fn round_to_typmod(&self, typmod: NumericTypmod) -> Self {
        let units = self.rounded_units(typmod.scale());
        let power = scale_power(typmod.scale());
        let rounded = if typmod.scale() < 0 { units * power } else { units / power };
        let is_nan = self.is_kind(NumericKind::NaN);
        let scale = Some(typmod.scale());
        Self {
            kind: is_nan.ite(&NumericKind::NaN.ast(), &NumericKind::Finite.ast()),
            finite: self.exceeds(typmod).ite(&real_zero(), &rounded),
            scale,
            digits: FractionalDigits::of_scale(scale),
        }
    }

    pub(crate) fn typmod_cast_raises(&self, typmod: NumericTypmod) -> Bool {
        let infinite = [NumericKind::NegInfinity, NumericKind::Infinity].map(|k| self.is_kind(k));
        Bool::or(&[&z3_or(&infinite), &self.exceeds(typmod)])
    }

    fn exceeds(&self, typmod: NumericTypmod) -> Bool {
        let limit = pow10_int(u32::from(typmod.precision())).to_real();
        let units = self.rounded_units(typmod.scale());
        Bool::or(&[units.ge(&limit), units.le(limit.unary_minus())])
    }

    /// The finite value rounded to `scale` digits, in units of 10^-scale. Z3 cannot prove in
    /// general that rounding a sum of such units changes nothing, so a value that is known to
    /// fit the scale stays as it is.
    fn rounded_units(&self, scale: i16) -> Real {
        let power = scale_power(scale);
        let units = if scale < 0 { &self.finite / power } else { &self.finite * power };
        if self.fits_scale(scale) { units } else { half_away_from_zero(&units).to_real() }
    }

    fn fits_scale(&self, scale: i16) -> bool {
        self.scale.is_some_and(|known| known <= scale)
    }
}

/// A bound on the distance between an exact product and the stored one. The engine allows any
/// value up to [`rounding_limit_domain`] for a proof and fixes it to zero for a counterexample.
pub(crate) fn rounding_limit() -> Real {
    Real::new_const("numeric_rounding_limit")
}

pub(crate) fn rounding_limit_domain() -> Bool {
    let limit = rounding_limit();
    let largest = Real::from_rational(1, 1) / pow10_int(SHORT_FRACTIONAL_DIGITS).to_real();
    Bool::and(&[&limit.ge(real_zero()), &limit.le(largest.simplify())])
}

// PostgreSQL: rounds half away from zero, so the error is a function of the magnitude alone and
// rounding never changes the sign of a product or moves zero.
fn rounded_product(exact: &Real) -> Result<Real> {
    let zero = real_zero();
    let negative = exact.lt(&zero);
    let magnitude = negative.ite(&exact.unary_minus(), exact);
    let error = FuncDecl::new("numeric_rounding_error", &[&Sort::real()], &Sort::real())
        .apply(&[&magnitude])
        .as_real()
        .ok_or_else(|| SolverError::invariant("the rounding error is not a real"))?;
    let limit = rounding_limit();
    let bounded = Bool::and(&[&error.ge(limit.unary_minus()), &error.le(&limit)]);
    let shifted = Real::add(&[&magnitude, &bounded.ite(&error, &zero)]);
    let keeps_sign = Bool::and(&[&magnitude.gt(&zero), &shifted.gt(&zero)]);
    let rounded = keeps_sign.ite(&shifted, &zero);
    Ok(negative.ite(&rounded.unary_minus(), &rounded))
}

// PostgreSQL: rounds half away from zero. Rounding half up differs only on a negative tie, where it
// gives the next whole number above.
fn half_away_from_zero(units: &Real) -> Int {
    let raised = units + Real::from_rational(1, 2);
    let half_up = raised.to_int();
    let negative_tie = Bool::and(&[units.lt(real_zero()), half_up.to_real().eq(&raised)]);
    negative_tie.ite(&(&half_up - Int::from_i64(1)), &half_up)
}

/// The scale that a sum of, or a choice between, values of these scales fits.
fn common_scale(scales: impl IntoIterator<Item = Option<i16>>) -> Option<i16> {
    scales.into_iter().try_fold(0, |widest: i16, scale| Some(widest.max(scale?)))
}

fn scale_power(scale: i16) -> Real {
    pow10_int(u32::from(scale.unsigned_abs())).to_real()
}

fn kind_by_precedence(is_nan: &Bool, has_infinity: &Bool, has_neg_infinity: &Bool) -> Int {
    let infinite_or_finite =
        has_neg_infinity.ite(&NumericKind::NegInfinity.ast(), &NumericKind::Finite.ast());
    let signed = has_infinity.ite(&NumericKind::Infinity.ast(), &infinite_or_finite);
    is_nan.ite(&NumericKind::NaN.ast(), &signed)
}

// PostgreSQL: casts int to numeric exactly.
pub(crate) fn promote_int_to_numeric(value: &SymInt) -> SymNumeric {
    value.map(|int| SymNumericVal::finite(Real::from_int(int), Some(0)))
}

pub(crate) fn numeric_literal_val(value: &Numeric) -> Result<SymNumericVal> {
    match value {
        Numeric::NegInfinity => Ok(SymNumericVal::special(NumericKind::NegInfinity)),
        Numeric::Finite(decimal) => {
            let (numerator, denominator) = decimal.to_rational_parts();
            let exact = Real::from_rational_str(&numerator, &denominator).ok_or_else(|| {
                SolverError::invariant(format!("numeric literal {decimal} is not a Z3 rational"))
            })?;
            Ok(SymNumericVal::finite(exact, i16::try_from(decimal.fractional_digits()).ok()))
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
    scales: Vec<Option<i16>>,
    digits: FractionalDigits,
}

impl NumericSumTerms {
    fn push(&mut self, active: Bool, cell: &SymNumericVal) {
        let active_kind = |kind| Bool::and(&[&active, &cell.is_kind(kind)]);
        self.nans.push(active_kind(NumericKind::NaN));
        self.infinities.push(active_kind(NumericKind::Infinity));
        self.neg_infinities.push(active_kind(NumericKind::NegInfinity));
        self.finites.push(active.ite(&cell.finite, &real_zero()));
        self.scales.push(cell.scale);
        self.digits = self.digits.widest(cell.digits);
        self.actives.push(active);
    }

    // SQL: SUM ignores NULLs and returns NULL over zero non-NULL rows; val holds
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
            val: SymNumericVal::with_kind(
                kind,
                &z3_sum_reals(&self.finites),
                common_scale(self.scales.iter().copied()),
                self.digits,
            ),
        }
    }
}

pub(crate) fn sum_numerics<'a>(
    counted: impl IntoIterator<Item = (&'a SymVal, &'a Bool)>,
) -> Result<SymNumeric> {
    let mut terms = NumericSumTerms::default();
    for (value, flag) in counted {
        terms.push(flag.clone(), &value.as_numeric()?.val);
    }
    Ok(terms.total())
}
