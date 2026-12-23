use std::cell::{Cell, RefCell};

use sqlws_ir::temporal::{MICROS_PER_DAY, MICROS_PER_SECOND};
use sqlws_ir::{CalendarUnit, Date, TimeField, TimeMap, TimeOp, TimeStep, Timestamp};
use z3::ast::{Bool, Int, Real};

use crate::error::{Result, SolverError};
use crate::sym::{NumericKind, SymInt, SymNumeric, SymNumericVal, SymVal};
use crate::text_domain::TextDomain;

const DAYS_FROM_1970_TO_2000: i64 = 10_957;
const DAYS_FROM_0000_03_01_TO_2000_01_01: i64 = 730_425;
const DAYS_FROM_MARCH_TO_JANUARY: i64 = 306;
/// The first day of each month in a year that starts in March, and the length of each month.
/// February comes last, so its leap day moves no other month.
const MONTH_STARTS: [i64; 12] = [0, 31, 61, 92, 122, 153, 184, 214, 245, 275, 306, 337];
const MONTH_LENGTHS: [i64; 11] = [31, 30, 31, 30, 31, 31, 30, 31, 30, 31, 31];
const JANUARY: i64 = 10;
const MONTHS_FROM_JANUARY_TO_MARCH: i64 = 2;
const DAYS_FROM_2000_TO_2024: i64 = 8_766;

/// What encoding a scalar needs besides its columns.
pub(crate) struct ScalarCx<'a> {
    pub(crate) text: &'a TextDomain,
    pub(crate) times: TimeTerms,
}

/// The unknowns and facts that date/time functions add to a query.
#[derive(Default)]
pub(crate) struct TimeTerms {
    months: RefCell<Months>,
    facts: RefCell<Vec<Bool>>,
    in_range: RefCell<Vec<Bool>>,
    may_skip: Cell<bool>,
}

#[derive(Default)]
struct Months {
    known: Vec<Month>,
    of_day: Vec<(Int, usize)>,
    of_index: Vec<(Int, usize)>,
}

/// A month of the calendar: `index` counts months from March of year 0, and `start` is its first
/// day, counted from 2000-01-01.
#[derive(Clone)]
struct Month {
    cycle: Int,
    century: Int,
    leap_cycle: Int,
    year: Int,
    march_year: Int,
    since_march: Int,
    year_start: Int,
    is_leap_year: Bool,
    index: Int,
    start: Int,
    length: Int,
}

fn int(value: i64) -> Int {
    Int::from_i64(value)
}

fn between(low: i64, value: &Int, high: i64) -> Bool {
    Bool::and(&[&value.ge(int(low)), &value.le(int(high))])
}

fn pick(selector: &Int, options: &[i64], last: Int) -> Int {
    let positions: Vec<(i64, &i64)> = (0..).zip(options).collect();
    positions
        .into_iter()
        .rev()
        .fold(last, |rest, (position, option)| selector.eq(int(position)).ite(&int(*option), &rest))
}

impl<'a> ScalarCx<'a> {
    pub(crate) fn new(text: &'a TextDomain) -> Self {
        Self { text, times: TimeTerms::default() }
    }
}

impl Month {
    fn unknown(number: usize) -> (Self, Vec<Bool>) {
        let part = |name: &str| Int::new_const(format!("month{number}_{name}"));
        let (cycle, century, leap_cycle, year, since_march) =
            (part("cycle"), part("century"), part("leap_cycle"), part("year"), part("month"));
        let march_year = &cycle * 400 + &century * 100 + &leap_cycle * 4 + &year;
        let year_start = &cycle * 146_097 + &century * 36_524 + &leap_cycle * 1_461 + &year * 365
            - DAYS_FROM_0000_03_01_TO_2000_01_01;
        let ends_in_leap_february = Bool::and(&[
            &year.eq(int(3)),
            &Bool::or(&[&leap_cycle.lt(int(24)), &century.eq(int(3))]),
        ]);
        let is_leap_year = Bool::and(&[
            &year.eq(int(0)),
            &Bool::or(&[&leap_cycle.gt(int(0)), &century.eq(int(0))]),
        ]);
        let february = ends_in_leap_february.ite(&int(29), &int(28));
        let [first_months @ .., last_month] = MONTH_STARTS;
        let (index, start, length) = (part("index"), part("start"), part("length"));
        let facts = vec![
            between(0, &century, 3),
            between(0, &leap_cycle, 24),
            between(0, &year, 3),
            between(0, &since_march, 11),
            index.eq(&march_year * 12 + &since_march),
            start.eq(&year_start + pick(&since_march, &first_months, int(last_month))),
            length.eq(pick(&since_march, &MONTH_LENGTHS, february)),
            between(28, &length, 31),
        ];
        let month = Self {
            cycle,
            century,
            leap_cycle,
            year,
            march_year,
            since_march,
            year_start,
            is_leap_year,
            index,
            start,
            length,
        };
        (month, facts)
    }

    /// The last three facts follow from the first, and let Z3 find the year one part at a time.
    fn holds(&self, day: &Int) -> Vec<Bool> {
        let in_cycle = day + DAYS_FROM_0000_03_01_TO_2000_01_01 - &self.cycle * 146_097;
        let in_century = &in_cycle - &self.century * 36_524;
        let in_leap_cycle = &in_century - &self.leap_cycle * 1_461;
        vec![
            Bool::and(&[&self.start.le(day), &day.lt(&self.start + &self.length)]),
            between(0, &in_cycle, 146_096),
            between(0, &in_century, 36_524),
            between(0, &in_leap_cycle, 1_460),
            between(0, &(day - &self.year_start), 365),
        ]
    }

    /// Each month in between is 28 to 31 days long.
    fn precedes(&self, later: &Self) -> Bool {
        let months_between = &later.index - &self.index - 1;
        let next = &self.start + &self.length;
        self.index.lt(&later.index).implies(Bool::and(&[
            &(&next + &months_between * 28).le(&later.start),
            &later.start.le(&next + &months_between * 31),
        ]))
    }

    fn same_as(&self, other: &Self) -> Bool {
        let same = Bool::and(&[&self.start.eq(&other.start), &self.length.eq(&other.length)]);
        self.index.eq(&other.index).implies(&same)
    }

    fn is_after_new_year(&self) -> Bool {
        self.since_march.ge(int(JANUARY))
    }

    fn civil_year(&self) -> Int {
        &self.march_year + self.is_after_new_year().ite(&int(1), &int(0))
    }

    fn civil_month(&self) -> Int {
        self.is_after_new_year().ite(&(&self.since_march - 9), &(&self.since_march + 3))
    }

    fn day_of_year(&self, day: &Int) -> Int {
        let from_march = day - &self.year_start;
        let since_new_year = self.is_leap_year.ite(&int(61), &int(60)) + &from_march;
        self.is_after_new_year()
            .ite(&(&from_march - DAYS_FROM_MARCH_TO_JANUARY + 1), &since_new_year)
    }
}

impl TimeTerms {
    /// Limits the times computed since the last call to `PostgreSQL`'s range in every database
    /// where the row is present.
    pub(crate) fn require_in_range(&self, present: &Bool) {
        let pending = self.in_range.take();
        if self.may_skip.get() {
            return;
        }
        self.facts.borrow_mut().extend(pending.iter().map(|in_range| present.implies(in_range)));
    }

    /// Runs `encode` without limiting the times that it computes, because `PostgreSQL` may skip
    /// them: `length <> '1h' OR ends_at = starts_at + interval '1 hour'` accepts any `starts_at`
    /// of another length.
    pub(crate) fn may_skip<T>(&self, encode: impl FnOnce() -> T) -> T {
        let outer = self.may_skip.replace(true);
        let encoded = encode();
        self.may_skip.set(outer);
        encoded
    }

    /// Puts every value whose month matters in January or February 2024, and every month within a
    /// century of them. Those two months have a last day to clamp to and a leap day. They belong to
    /// the year that starts in March 2023, which is `5 * 400 + 0 * 100 + 5 * 4 + 3`.
    pub(crate) fn recent(&self) -> Vec<Bool> {
        let months = self.months.borrow();
        let read = months.of_day.iter().filter_map(|(_, position)| months.known.get(*position));
        let read = read.flat_map(|month| {
            let Month { leap_cycle, year, since_march, .. } = month;
            [leap_cycle.eq(int(5)), year.eq(int(3)), since_march.ge(int(JANUARY))]
        });
        let nearby = months.known.iter();
        let nearby = nearby.flat_map(|month| [month.cycle.eq(int(5)), month.century.eq(int(0))]);
        read.chain(nearby).collect()
    }

    /// The facts added since the last call.
    pub(crate) fn take_facts(&self) -> Vec<Bool> {
        self.facts.take()
    }

    fn month_of(&self, day: &Int) -> Month {
        self.find_or_add(|months| &mut months.of_day, day, |month| month.holds(day))
    }

    fn month_at(&self, index: &Int) -> Month {
        self.find_or_add(|months| &mut months.of_index, index, |month| vec![month.index.eq(index)])
    }

    /// The start of a month grows with its index. That follows from the definition, but Z3 finds
    /// it only by trying years, so the pairs are stated.
    fn find_or_add(
        &self,
        by: fn(&mut Months) -> &mut Vec<(Int, usize)>,
        key: &Int,
        definition: impl FnOnce(&Month) -> Vec<Bool>,
    ) -> Month {
        let mut months = self.months.borrow_mut();
        let known = by(&mut months).iter().find(|(known, _)| known == key).map(|(_, at)| *at);
        if let Some(month) = known.and_then(|position| months.known.get(position)) {
            return month.clone();
        }
        let position = months.known.len();
        let (month, limits) = Month::unknown(position);
        let mut facts = self.facts.borrow_mut();
        facts.extend(limits);
        facts.extend(definition(&month));
        for other in &months.known {
            facts.extend([month.precedes(other), other.precedes(&month), month.same_as(other)]);
        }
        by(&mut months).push((key.clone(), position));
        months.known.push(month.clone());
        month
    }

    pub(super) fn eval(&self, op: &TimeOp, val: Option<&SymVal>) -> Result<SymVal> {
        let Some(val) = val else {
            return Ok(SymVal::null_of_type(op.result_type(sqlws_ir::SqlType::Timestamp)));
        };
        match (op, val) {
            (TimeOp::ToDate, SymVal::Date(_))
            | (TimeOp::ToTimestamp, SymVal::Timestamp(_))
            | (TimeOp::ToTimestampTz, SymVal::TimestampTz(_)) => Ok(val.clone()),
            (TimeOp::ToDate, SymVal::Timestamp(at) | SymVal::TimestampTz(at)) => {
                Ok(SymVal::Date(day_of(at)))
            }
            (TimeOp::ToTimestamp, SymVal::TimestampTz(at)) => Ok(SymVal::Timestamp(at.clone())),
            (TimeOp::ToTimestampTz, SymVal::Timestamp(at)) => Ok(SymVal::TimestampTz(at.clone())),
            (TimeOp::ToTimestamp, SymVal::Date(date)) => Ok(SymVal::Timestamp(self.midnight(date))),
            (TimeOp::ToTimestampTz, SymVal::Date(date)) => {
                Ok(SymVal::TimestampTz(self.midnight(date)))
            }
            (TimeOp::Map(map), SymVal::Timestamp(at)) => Ok(SymVal::Timestamp(self.map(map, at))),
            (TimeOp::Map(map), SymVal::TimestampTz(at)) => {
                Ok(SymVal::TimestampTz(self.map(map, at)))
            }
            (TimeOp::Extract(field), SymVal::Date(date)) => {
                Ok(SymVal::Numeric(self.extract(*field, date, &DATE_LIMITS)))
            }
            (TimeOp::Extract(field), SymVal::Timestamp(at) | SymVal::TimestampTz(at)) => {
                Ok(SymVal::Numeric(self.extract(*field, at, &TIMESTAMP_LIMITS)))
            }
            _ => Err(SolverError::invariant("expected a date/time value")),
        }
    }

    fn midnight(&self, date: &SymInt) -> SymInt {
        let midnight = &date.val * MICROS_PER_DAY;
        self.finite_or(date, &DATE_LIMITS, &midnight, |infinite| {
            infinite
                .eq(int(DATE_LIMITS.infinity))
                .ite(&int(TIMESTAMP_LIMITS.infinity), &int(TIMESTAMP_LIMITS.neg_infinity))
        })
    }

    fn map(&self, map: &TimeMap, at: &SymInt) -> SymInt {
        let first = self.step(map.first, &at.val);
        let moved = map.later.iter().fold(first, |earlier, (from, step)| {
            at.val.ge(int(from.micros())).ite(&self.step(*step, &at.val), &earlier)
        });
        self.finite_or(at, &TIMESTAMP_LIMITS, &moved, Int::clone)
    }

    fn finite_or(
        &self,
        source: &SymInt,
        limits: &Limits,
        result: &Int,
        infinite: impl FnOnce(&Int) -> Int,
    ) -> SymInt {
        let is_infinite = limits.is_infinite(&source.val);
        let in_range = between(Timestamp::MIN.micros(), result, Timestamp::MAX.micros());
        self.in_range.borrow_mut().push(Bool::or(&[&source.is_null, &is_infinite, &in_range]));
        source.map(|value| is_infinite.ite(&infinite(value), result))
    }

    fn step(&self, step: TimeStep, at: &Int) -> Int {
        match step {
            TimeStep::AddMicros(micros) => at + micros,
            TimeStep::Bin { stride, origin } => {
                let stride = Int::from_u64(stride.get());
                at - (at - origin.micros()).modulo(&stride)
            }
            TimeStep::Trunc(unit) => {
                self.trunc(unit, &TIMESTAMP_LIMITS.calendar_day(at)) * MICROS_PER_DAY
            }
            TimeStep::AddMonths(months) => {
                let day = TIMESTAMP_LIMITS.calendar_day(at);
                let source = self.month_of(&day);
                let target = self.month_at(&(&source.index + i64::from(months)));
                let days_in = &day - &source.start;
                let last = &target.length - 1;
                let kept = days_in.lt(&target.length).ite(&days_in, &last);
                (&target.start + kept) * MICROS_PER_DAY + time_of_day(at)
            }
        }
    }

    fn trunc(&self, unit: CalendarUnit, day: &Int) -> Int {
        let month = self.month_of(day);
        if unit == CalendarUnit::Month {
            return month.start;
        }
        let from_origin =
            &month.index + MONTHS_FROM_JANUARY_TO_MARCH - i64::from(unit.first_year()) * 12;
        let past = from_origin.modulo(int(unit.months().into()));
        self.month_at(&(&month.index - past)).start
    }

    fn extract(&self, field: TimeField, source: &SymInt, limits: &Limits) -> SymNumeric {
        let is_infinite = limits.is_infinite(&source.val);
        let micros = &source.val * limits.micros_per_unit;
        let finite = self.field(field, &micros, &limits.calendar_day(&source.val));
        let scale = Some(fractional_digits(field));
        if !field.grows_without_bound() {
            let is_null = Bool::or(&[&source.is_null, &is_infinite]);
            return SymNumeric { is_null, val: SymNumericVal::finite(finite, scale) };
        }
        let infinity = source
            .val
            .eq(int(limits.infinity))
            .ite(&NumericKind::Infinity.ast(), &NumericKind::NegInfinity.ast());
        let finite = is_infinite.ite(&crate::z3_ops::real_zero(), &finite);
        let mut val = SymNumericVal::finite(finite, scale);
        val.kind = is_infinite.ite(&infinity, &NumericKind::Finite.ast());
        SymNumeric { is_null: source.is_null.clone(), val }
    }

    fn field(&self, field: TimeField, micros: &Int, day: &Int) -> Real {
        const MINUTE: i64 = 60 * MICROS_PER_SECOND;
        let within = |unit: i64| micros.modulo(int(unit));
        let whole = |number: Int| Real::from_int(&number);
        match field {
            TimeField::Epoch => {
                let since_1970 = micros + DAYS_FROM_1970_TO_2000 * MICROS_PER_DAY;
                Real::from_int(&since_1970) / Real::from_rational(MICROS_PER_SECOND, 1)
            }
            TimeField::Year => {
                let year = self.month_of(day).civil_year();
                whole(year.gt(int(0)).ite(&year, &(&year - 1)))
            }
            TimeField::Quarter => whole((self.month_of(day).civil_month() + 2).div(int(3))),
            TimeField::Month => whole(self.month_of(day).civil_month()),
            TimeField::Day => whole(day - self.month_of(day).start + 1),
            TimeField::DayOfWeek => whole((day - 1).modulo(int(7))),
            TimeField::IsoDayOfWeek => whole((day - 2).modulo(int(7)) + 1),
            TimeField::DayOfYear => whole(self.month_of(day).day_of_year(day)),
            TimeField::Hour => whole(time_of_day(micros).div(int(60 * MINUTE))),
            TimeField::Minute => whole(within(60 * MINUTE).div(int(MINUTE))),
            TimeField::Second => whole(within(MINUTE)) / Real::from_rational(MICROS_PER_SECOND, 1),
            TimeField::Milliseconds => whole(within(MINUTE)) / Real::from_rational(1_000, 1),
            TimeField::Microseconds => whole(within(MINUTE)),
        }
    }
}

/// The most fractional digits a value of `field` has.
const fn fractional_digits(field: TimeField) -> i16 {
    match field {
        TimeField::Epoch | TimeField::Second => 6,
        TimeField::Milliseconds => 3,
        TimeField::Year
        | TimeField::Quarter
        | TimeField::Month
        | TimeField::Day
        | TimeField::DayOfWeek
        | TimeField::IsoDayOfWeek
        | TimeField::DayOfYear
        | TimeField::Hour
        | TimeField::Minute
        | TimeField::Microseconds => 0,
    }
}

struct Limits {
    neg_infinity: i64,
    infinity: i64,
    micros_per_unit: i64,
}

const DATE_LIMITS: Limits = Limits {
    neg_infinity: Date::NEG_INFINITY.days() as i64,
    infinity: Date::INFINITY.days() as i64,
    micros_per_unit: MICROS_PER_DAY,
};

const TIMESTAMP_LIMITS: Limits = Limits {
    neg_infinity: Timestamp::NEG_INFINITY.micros(),
    infinity: Timestamp::INFINITY.micros(),
    micros_per_unit: 1,
};

impl Limits {
    fn is_infinite(&self, value: &Int) -> Bool {
        Bool::or(&[&value.eq(int(self.neg_infinity)), &value.eq(int(self.infinity))])
    }

    /// The day of a finite value. An infinite one has no month, so it gets a day in the months
    /// that [`TimeTerms::recent`] allows.
    fn calendar_day(&self, value: &Int) -> Int {
        self.is_infinite(value)
            .ite(&int(DAYS_FROM_2000_TO_2024), &day(&(value * self.micros_per_unit)))
    }
}

fn day(micros: &Int) -> Int {
    micros.div(int(MICROS_PER_DAY))
}

fn time_of_day(micros: &Int) -> Int {
    micros.modulo(int(MICROS_PER_DAY))
}

fn day_of(at: &SymInt) -> SymInt {
    at.map(|micros| {
        let finite =
            micros.eq(int(TIMESTAMP_LIMITS.infinity)).ite(&int(DATE_LIMITS.infinity), &day(micros));
        micros.eq(int(TIMESTAMP_LIMITS.neg_infinity)).ite(&int(DATE_LIMITS.neg_infinity), &finite)
    })
}

#[cfg(test)]
mod tests;
