use std::fmt;
use std::iter::Peekable;
use std::str::Chars;

use sqlws_ir::{BinaryOp, Date, ScalarExpression, SqlType};
use thiserror::Error;

use super::temporal::{TemporalType, TemporalValue};
use crate::temporal::TemporalError;

/// A built-in `PostgreSQL` range type over a temporal subtype.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RangeType {
    DateRange,
    TsRange,
    TstzRange,
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum RangeError {
    #[error("malformed range literal: \"{input}\": {detail}")]
    Malformed { input: String, detail: MalformedRangeDetail },
    #[error(
        "invalid range bound flags \"{flags}\": valid values are \"[]\", \"[)\", \"(]\", and \"()\""
    )]
    InvalidBoundFlags { flags: String },
    #[error("range constructor flags argument must not be null")]
    NullBoundFlags,
    #[error("range lower bound must be less than or equal to range upper bound")]
    LowerAboveUpper,
    #[error("operator does not exist: {element} <@ {range} (its elements are {})", range.subtype())]
    ElementType { range: RangeType, element: SqlType },
    #[error("{range} bounds must be {}, found {bound}", range.subtype())]
    BoundType { range: RangeType, bound: SqlType },
}

/// `PostgreSQL`'s `DETAIL` line for a malformed range literal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MalformedRangeDetail {
    JunkAfterEmpty,
    MissingLeftBracket,
    MissingComma,
    TooManyCommas,
    JunkAfterRightBracket,
    UnexpectedEnd,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RangeBound {
    pub(super) value: TemporalValue,
    pub(super) inclusive: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ConstRange {
    Empty,
    Bounded { lower: Option<RangeBound>, upper: Option<RangeBound> },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum RangeText {
    Empty,
    Bounds { lower: Option<String>, upper: Option<String>, flags: BoundFlags },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct BoundFlags {
    pub(super) lower_inclusive: bool,
    pub(super) upper_inclusive: bool,
}

#[derive(Debug)]
pub(super) enum RangeBuildError {
    Range(RangeError),
    Temporal(TemporalError),
}

impl RangeType {
    /// The element type of the range.
    #[must_use]
    pub const fn subtype(self) -> SqlType {
        self.temporal_subtype().sql_type()
    }

    pub(super) const fn temporal_subtype(self) -> TemporalType {
        match self {
            Self::DateRange => TemporalType::Date,
            Self::TsRange => TemporalType::Timestamp,
            Self::TstzRange => TemporalType::TimestampTz,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::DateRange => "daterange",
            Self::TsRange => "tsrange",
            Self::TstzRange => "tstzrange",
        }
    }
}

impl fmt::Display for RangeType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl fmt::Display for MalformedRangeDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::JunkAfterEmpty => "Junk after \"empty\" key word.",
            Self::MissingLeftBracket => "Missing left parenthesis or bracket.",
            Self::MissingComma => "Missing comma after lower bound.",
            Self::TooManyCommas => "Too many commas.",
            Self::JunkAfterRightBracket => "Junk after right parenthesis or bracket.",
            Self::UnexpectedEnd => "Unexpected end of input.",
        })
    }
}

impl BoundFlags {
    pub(super) const DEFAULT: Self = Self { lower_inclusive: true, upper_inclusive: false };

    // PostgreSQL's range_parse_flags: exactly two bytes, `[` or `(` then `]` or `)`.
    pub(super) fn parse(flags: &str) -> Result<Self, RangeError> {
        let invalid = || RangeError::InvalidBoundFlags { flags: flags.to_owned() };
        let [lower, upper] = flags.as_bytes() else {
            return Err(invalid());
        };
        let lower_inclusive = match lower {
            b'[' => true,
            b'(' => false,
            _ => return Err(invalid()),
        };
        let upper_inclusive = match upper {
            b']' => true,
            b')' => false,
            _ => return Err(invalid()),
        };
        Ok(Self { lower_inclusive, upper_inclusive })
    }
}

// PostgreSQL's range_parse: optional leading whitespace, `empty` in any case, or a bracket,
// two comma-separated bounds (empty means unbounded) and a closing bracket.
pub(super) fn parse_range_text(input: &str) -> Result<RangeText, MalformedRangeDetail> {
    let mut chars = input.chars().peekable();
    skip_c_spaces(&mut chars);
    let rest: String = chars.clone().collect();
    if rest.get(..5).is_some_and(|keyword| keyword.eq_ignore_ascii_case("empty")) {
        return parse_empty_keyword(&rest);
    }
    let lower_inclusive = match chars.next() {
        Some('[') => true,
        Some('(') => false,
        Some(_) | None => return Err(MalformedRangeDetail::MissingLeftBracket),
    };
    let lower = parse_bound(&mut chars)?;
    if chars.next() != Some(',') {
        return Err(MalformedRangeDetail::MissingComma);
    }
    let upper = parse_bound(&mut chars)?;
    let upper_inclusive = match chars.next() {
        Some(']') => true,
        Some(')') => false,
        Some(_) | None => return Err(MalformedRangeDetail::TooManyCommas),
    };
    skip_c_spaces(&mut chars);
    if chars.next().is_some() {
        return Err(MalformedRangeDetail::JunkAfterRightBracket);
    }
    Ok(RangeText::Bounds { lower, upper, flags: BoundFlags { lower_inclusive, upper_inclusive } })
}

fn parse_empty_keyword(rest: &str) -> Result<RangeText, MalformedRangeDetail> {
    let after_keyword = rest.get(5..).unwrap_or_default();
    if after_keyword.chars().all(is_c_space) {
        return Ok(RangeText::Empty);
    }
    Err(MalformedRangeDetail::JunkAfterEmpty)
}

// PostgreSQL's range_parse_bound: double quotes group text (a doubled quote inside quotes is a
// literal quote), a backslash escapes the next character, and nothing is trimmed.
fn parse_bound(chars: &mut Peekable<Chars<'_>>) -> Result<Option<String>, MalformedRangeDetail> {
    if matches!(chars.peek(), Some(',' | ')' | ']')) {
        return Ok(None);
    }
    let mut bound = String::new();
    let mut in_quote = false;
    loop {
        if !in_quote && matches!(chars.peek(), Some(',' | ')' | ']')) {
            return Ok(Some(bound));
        }
        let Some(ch) = chars.next() else {
            return Err(MalformedRangeDetail::UnexpectedEnd);
        };
        match ch {
            '\\' => bound.push(chars.next().ok_or(MalformedRangeDetail::UnexpectedEnd)?),
            '"' if !in_quote => in_quote = true,
            '"' if chars.peek() == Some(&'"') => {
                chars.next();
                bound.push('"');
            }
            '"' => in_quote = false,
            other => bound.push(other),
        }
    }
}

fn skip_c_spaces(chars: &mut Peekable<Chars<'_>>) {
    while chars.next_if(|ch| is_c_space(*ch)).is_some() {}
}

// PostgreSQL skips C isspace() characters, which include vertical tab and form feed.
const fn is_c_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r')
}

// PostgreSQL's make_range: range_serialize rejects lower > upper and turns equal bounds that are
// not both inclusive into the empty range; daterange is then canonicalized to `[)` form.
pub(super) fn make_range(
    range_type: RangeType,
    lower: Option<RangeBound>,
    upper: Option<RangeBound>,
) -> Result<ConstRange, RangeBuildError> {
    let range = serialize_range(lower, upper).map_err(RangeBuildError::Range)?;
    let (ConstRange::Bounded { lower, upper }, RangeType::DateRange) = (range, range_type) else {
        return Ok(range);
    };
    let lower = lower.map(canonical_lower).transpose().map_err(RangeBuildError::Temporal)?;
    let upper = upper.map(canonical_upper).transpose().map_err(RangeBuildError::Temporal)?;
    serialize_range(lower, upper).map_err(RangeBuildError::Range)
}

fn serialize_range(
    lower: Option<RangeBound>,
    upper: Option<RangeBound>,
) -> Result<ConstRange, RangeError> {
    let (Some(low), Some(high)) = (lower, upper) else {
        return Ok(ConstRange::Bounded { lower, upper });
    };
    match low.value.cmp(&high.value) {
        std::cmp::Ordering::Greater => Err(RangeError::LowerAboveUpper),
        std::cmp::Ordering::Equal if !(low.inclusive && high.inclusive) => Ok(ConstRange::Empty),
        std::cmp::Ordering::Equal | std::cmp::Ordering::Less => {
            Ok(ConstRange::Bounded { lower, upper })
        }
    }
}

// PostgreSQL's daterange_canonical: a finite exclusive lower bound becomes the next day inclusive,
// a finite inclusive upper bound the next day exclusive; `infinity` values are left unchanged.
fn canonical_lower(bound: RangeBound) -> Result<RangeBound, TemporalError> {
    let Some(date) = finite_date(bound.value).filter(|_| !bound.inclusive) else {
        return Ok(bound);
    };
    next_day(date).map(|value| RangeBound { value, inclusive: true })
}

fn canonical_upper(bound: RangeBound) -> Result<RangeBound, TemporalError> {
    let Some(date) = finite_date(bound.value).filter(|_| bound.inclusive) else {
        return Ok(bound);
    };
    next_day(date).map(|value| RangeBound { value, inclusive: false })
}

fn finite_date(value: TemporalValue) -> Option<Date> {
    let TemporalValue::Date(date) = value else {
        return None;
    };
    date.is_finite().then_some(date)
}

fn next_day(date: Date) -> Result<TemporalValue, TemporalError> {
    date.checked_add_days(1)
        .map(TemporalValue::Date)
        .ok_or_else(|| TemporalError::OutOfRange { ty: SqlType::Date, input: date.to_string() })
}

// SQL range containment: elem <@ range is NULL for a NULL element, FALSE for the empty range, and
// otherwise checks each bounded side, inclusive or exclusive.
pub(super) fn containment(
    element: ScalarExpression,
    range: ConstRange,
    subtype: TemporalType,
) -> ScalarExpression {
    let neg_infinity = ScalarExpression::Literal(subtype.neg_infinity().literal());
    let ConstRange::Bounded { lower, upper } = range else {
        return binary(BinaryOp::Lt, element, neg_infinity);
    };
    let lower_check = lower.map(|bound| {
        let op = if bound.inclusive { BinaryOp::Gte } else { BinaryOp::Gt };
        binary(op, element.clone(), bound_literal(bound))
    });
    let upper_check = upper.map(|bound| {
        let op = if bound.inclusive { BinaryOp::Lte } else { BinaryOp::Lt };
        binary(op, element.clone(), bound_literal(bound))
    });
    match (lower_check, upper_check) {
        (Some(lower_check), Some(upper_check)) => binary(BinaryOp::And, lower_check, upper_check),
        (Some(check), None) | (None, Some(check)) => check,
        (None, None) => binary(BinaryOp::Gte, element, neg_infinity),
    }
}

fn bound_literal(bound: RangeBound) -> ScalarExpression {
    ScalarExpression::Literal(bound.value.literal())
}

fn binary(op: BinaryOp, left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{CivilDate, Date, SqlType, Timestamp};

    use super::{
        BoundFlags, ConstRange, MalformedRangeDetail, RangeBound, RangeBuildError, RangeError,
        RangeText, RangeType, containment, make_range, parse_range_text,
    };
    use crate::lower::temporal::{TemporalType, TemporalValue};
    use crate::temporal::TemporalError;

    fn day(year: i32, month: u8, day_of_month: u8) -> TemporalValue {
        let civil = CivilDate::new(year, month, day_of_month);
        TemporalValue::Date(Date::from_civil(civil).expect("valid date"))
    }

    fn bound(value: TemporalValue, inclusive: bool) -> RangeBound {
        RangeBound { value, inclusive }
    }

    fn date_range(lower: Option<RangeBound>, upper: Option<RangeBound>) -> ConstRange {
        make_range(RangeType::DateRange, lower, upper).expect("valid daterange")
    }

    fn bounds(lower: Option<&str>, upper: Option<&str>, flags: &str) -> RangeText {
        RangeText::Bounds {
            lower: lower.map(str::to_owned),
            upper: upper.map(str::to_owned),
            flags: BoundFlags::parse(flags).expect("valid flags"),
        }
    }

    #[test]
    fn parses_range_text_like_postgres_range_parse() {
        let cases = [
            ("[2026-11-01,2026-11-08)", bounds(Some("2026-11-01"), Some("2026-11-08"), "[)")),
            ("  (a,b]  ", bounds(Some("a"), Some("b"), "(]")),
            ("[ a , b ]", bounds(Some(" a "), Some(" b "), "[]")),
            ("(,)", bounds(None, None, "()")),
            ("[,b)", bounds(None, Some("b"), "[)")),
            ("[\"a,b\",\"c\"\"d\")", bounds(Some("a,b"), Some("c\"d"), "[)")),
            ("[a\\,b,c\\)]", bounds(Some("a,b"), Some("c)"), "[]")),
            ("[\"\",x)", bounds(Some(""), Some("x"), "[)")),
            ("empty", RangeText::Empty),
            (" EmPtY \t", RangeText::Empty),
        ];
        for (input, expected) in cases {
            assert_eq!(parse_range_text(input), Ok(expected), "input {input:?}");
        }
    }

    #[test]
    fn rejects_malformed_range_text_with_postgres_details() {
        let cases = [
            ("2026-11-03", MalformedRangeDetail::MissingLeftBracket),
            ("", MalformedRangeDetail::MissingLeftBracket),
            ("empty x", MalformedRangeDetail::JunkAfterEmpty),
            ("emptyx", MalformedRangeDetail::JunkAfterEmpty),
            ("[a)", MalformedRangeDetail::MissingComma),
            ("[a,b", MalformedRangeDetail::UnexpectedEnd),
            ("[a,b,c)", MalformedRangeDetail::TooManyCommas),
            ("[a,b) x", MalformedRangeDetail::JunkAfterRightBracket),
            ("[\"a,b)", MalformedRangeDetail::UnexpectedEnd),
            ("[a\\", MalformedRangeDetail::UnexpectedEnd),
        ];
        for (input, expected) in cases {
            assert_eq!(parse_range_text(input), Err(expected), "input {input:?}");
        }
    }

    #[test]
    fn parses_bound_flags_like_postgres_range_parse_flags() {
        assert_eq!(BoundFlags::parse("[)"), Ok(BoundFlags::DEFAULT));
        assert_eq!(
            BoundFlags::parse("(]"),
            Ok(BoundFlags { lower_inclusive: false, upper_inclusive: true })
        );
        for invalid in ["", "[", "[)]", "{}", "])", "[ )"] {
            assert_eq!(
                BoundFlags::parse(invalid),
                Err(RangeError::InvalidBoundFlags { flags: invalid.to_owned() })
            );
        }
    }

    #[test]
    fn canonicalizes_dateranges_to_half_open_form_like_postgres() {
        let (nov1, nov2, nov3) = (day(2026, 11, 1), day(2026, 11, 2), day(2026, 11, 3));
        assert_eq!(
            date_range(Some(bound(nov1, true)), Some(bound(nov1, true))),
            ConstRange::Bounded { lower: Some(bound(nov1, true)), upper: Some(bound(nov2, false)) }
        );
        assert_eq!(
            date_range(Some(bound(nov1, false)), Some(bound(nov2, true))),
            ConstRange::Bounded { lower: Some(bound(nov2, true)), upper: Some(bound(nov3, false)) }
        );
        assert_eq!(
            date_range(Some(bound(nov1, false)), Some(bound(nov1, true))),
            ConstRange::Empty
        );
        assert_eq!(
            date_range(Some(bound(nov1, false)), Some(bound(nov2, false))),
            ConstRange::Empty
        );
        let neg_infinity = TemporalValue::Date(Date::NEG_INFINITY);
        let infinity = TemporalValue::Date(Date::INFINITY);
        assert_eq!(
            date_range(Some(bound(neg_infinity, false)), Some(bound(infinity, true))),
            ConstRange::Bounded {
                lower: Some(bound(neg_infinity, false)),
                upper: Some(bound(infinity, true))
            }
        );
        assert_eq!(
            date_range(None, Some(bound(nov1, true))),
            ConstRange::Bounded { lower: None, upper: Some(bound(nov2, false)) }
        );
    }

    #[test]
    fn keeps_continuous_ranges_and_detects_empty_and_reversed_bounds() {
        let noon = TemporalValue::TimestampTz(Timestamp::from_micros(43_200_000_000).expect("ok"));
        let midnight = TemporalValue::TimestampTz(Timestamp::from_micros(0).expect("ok"));
        let make = |lower, upper| make_range(RangeType::TstzRange, lower, upper);
        assert!(matches!(
            make(Some(bound(noon, true)), Some(bound(noon, true))),
            Ok(ConstRange::Bounded { .. })
        ));
        assert!(matches!(
            make(Some(bound(noon, false)), Some(bound(noon, true))),
            Ok(ConstRange::Empty)
        ));
        assert!(matches!(
            make(Some(bound(midnight, false)), Some(bound(noon, false))),
            Ok(ConstRange::Bounded { .. })
        ));
        assert!(matches!(
            make(Some(bound(noon, true)), Some(bound(midnight, true))),
            Err(RangeBuildError::Range(RangeError::LowerAboveUpper))
        ));
        let infinity = TemporalValue::TimestampTz(Timestamp::INFINITY);
        assert!(matches!(
            make(Some(bound(infinity, true)), Some(bound(noon, false))),
            Err(RangeBuildError::Range(RangeError::LowerAboveUpper))
        ));
    }

    #[test]
    fn daterange_canonicalization_past_the_last_date_overflows() {
        let last = TemporalValue::Date(Date::MAX);
        assert!(matches!(
            make_range(RangeType::DateRange, Some(bound(last, false)), None),
            Err(RangeBuildError::Temporal(TemporalError::OutOfRange { ty: SqlType::Date, .. }))
        ));
    }

    #[test]
    fn lowers_containment_to_null_preserving_comparisons() {
        let element = sqlws_ir::ScalarExpression::Column(sqlws_ir::ColumnRef::unqualified(
            sqlws_ir::ColumnName::new("d"),
        ));
        let lowered = |range| containment(element.clone(), range, TemporalType::Date).to_string();
        let (nov1, nov8) = (day(2026, 11, 1), day(2026, 11, 8));
        let bounded =
            ConstRange::Bounded { lower: Some(bound(nov1, true)), upper: Some(bound(nov8, false)) };
        assert_eq!(lowered(bounded), "(d >= DATE '2026-11-01') AND (d < DATE '2026-11-08')");
        let open =
            ConstRange::Bounded { lower: Some(bound(nov1, false)), upper: Some(bound(nov8, true)) };
        assert_eq!(lowered(open), "(d > DATE '2026-11-01') AND (d <= DATE '2026-11-08')");
        let lower_only = ConstRange::Bounded { lower: Some(bound(nov1, true)), upper: None };
        assert_eq!(lowered(lower_only), "d >= DATE '2026-11-01'");
        let upper_only = ConstRange::Bounded { lower: None, upper: Some(bound(nov8, false)) };
        assert_eq!(lowered(upper_only), "d < DATE '2026-11-08'");
        let unbounded = ConstRange::Bounded { lower: None, upper: None };
        assert_eq!(lowered(unbounded), "d >= DATE '-infinity'");
        assert_eq!(lowered(ConstRange::Empty), "d < DATE '-infinity'");
    }
}
