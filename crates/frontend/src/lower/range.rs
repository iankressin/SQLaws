use std::cmp::Ordering;
use std::fmt;
use std::iter::Peekable;
use std::str::Chars;

use sqlws_ir::{BinaryOp, ScalarExpression, SqlType};
use thiserror::Error;

use super::rewrite::fold;
use super::temporal::{TemporalType, TemporalValue, out_of_range};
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
}

impl fmt::Display for RangeType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DateRange => "daterange",
            Self::TsRange => "tsrange",
            Self::TstzRange => "tstzrange",
        })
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
    const DATERANGE_CANONICAL: Self = Self { lower_inclusive: true, upper_inclusive: false };

    // PostgreSQL's range_parse_flags: exactly two bytes, `[` or `(` then `]` or `)`.
    pub(super) fn parse(flags: &str) -> Result<Self, RangeError> {
        let invalid = || RangeError::InvalidBoundFlags { flags: flags.to_owned() };
        let [lower, upper] = flags.as_bytes() else { return Err(invalid()) };
        let lower_inclusive = is_inclusive(char::from(*lower), '[', '(').ok_or_else(invalid)?;
        let upper_inclusive = is_inclusive(char::from(*upper), ']', ')').ok_or_else(invalid)?;
        Ok(Self { lower_inclusive, upper_inclusive })
    }
}

// PostgreSQL's range brackets: `[` and `]` include the bound beside them, `(` and `)` exclude it.
fn is_inclusive(bracket: char, inclusive: char, exclusive: char) -> Option<bool> {
    (bracket == inclusive || bracket == exclusive).then_some(bracket == inclusive)
}

// PostgreSQL's range_parse: optional leading whitespace, `empty` in any case, or a bracket,
// two comma-separated bounds (empty means unbounded) and a closing bracket.
pub(super) fn parse_range_text(input: &str) -> Result<RangeText, MalformedRangeDetail> {
    let rest = input.trim_start_matches(is_c_space);
    if rest.get(..5).is_some_and(|keyword| keyword.eq_ignore_ascii_case("empty")) {
        let after_keyword = rest.get(5..).unwrap_or_default();
        if !after_keyword.chars().all(is_c_space) {
            return Err(MalformedRangeDetail::JunkAfterEmpty);
        }
        return Ok(RangeText::Empty);
    }
    let mut chars = rest.chars().peekable();
    let lower_bracket = chars.next().and_then(|ch| is_inclusive(ch, '[', '('));
    let lower_inclusive = lower_bracket.ok_or(MalformedRangeDetail::MissingLeftBracket)?;
    let lower = parse_bound(&mut chars)?;
    if chars.next() != Some(',') {
        return Err(MalformedRangeDetail::MissingComma);
    }
    let upper = parse_bound(&mut chars)?;
    let upper_bracket = chars.next().and_then(|ch| is_inclusive(ch, ']', ')'));
    let upper_inclusive = upper_bracket.ok_or(MalformedRangeDetail::TooManyCommas)?;
    skip_c_spaces(&mut chars);
    if chars.next().is_some() {
        return Err(MalformedRangeDetail::JunkAfterRightBracket);
    }
    Ok(RangeText::Bounds { lower, upper, flags: BoundFlags { lower_inclusive, upper_inclusive } })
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
        let Some(ch) = chars.next() else { return Err(MalformedRangeDetail::UnexpectedEnd) };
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
    let BoundFlags { lower_inclusive, upper_inclusive } = BoundFlags::DATERANGE_CANONICAL;
    let lower = lower.map(|bound| canonical_date_bound(bound, lower_inclusive)).transpose()?;
    let upper = upper.map(|bound| canonical_date_bound(bound, upper_inclusive)).transpose()?;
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
        Ordering::Greater => Err(RangeError::LowerAboveUpper),
        Ordering::Equal if !(low.inclusive && high.inclusive) => Ok(ConstRange::Empty),
        Ordering::Equal | Ordering::Less => Ok(ConstRange::Bounded { lower, upper }),
    }
}

// PostgreSQL's daterange_canonical: a finite exclusive lower bound becomes the next day inclusive,
// a finite inclusive upper bound the next day exclusive; `infinity` values are left unchanged.
fn canonical_date_bound(
    bound: RangeBound,
    canonical_inclusive: bool,
) -> Result<RangeBound, RangeBuildError> {
    let TemporalValue::Date(date) = bound.value else { return Ok(bound) };
    if bound.inclusive == canonical_inclusive || !date.is_finite() {
        return Ok(bound);
    }
    let next_day = date.checked_add_days(1).ok_or_else(|| out_of_range(SqlType::Date, date));
    let value = TemporalValue::Date(next_day.map_err(RangeBuildError::Temporal)?);
    Ok(RangeBound { value, inclusive: canonical_inclusive })
}

// SQL range containment: elem <@ range is NULL for a NULL element, FALSE for the empty range, and
// otherwise checks each bounded side, inclusive or exclusive.
pub(super) fn containment(
    element: ScalarExpression,
    range: ConstRange,
    subtype: TemporalType,
) -> ScalarExpression {
    let neg_infinity = subtype.neg_infinity().expr();
    let ConstRange::Bounded { lower, upper } = range else {
        return ScalarExpression::binary(BinaryOp::Lt, element, neg_infinity);
    };
    let check = |bound: RangeBound, inclusive_op, exclusive_op| {
        let op = if bound.inclusive { inclusive_op } else { exclusive_op };
        ScalarExpression::binary(op, element.clone(), bound.value.expr())
    };
    let lower_check = lower.map(|bound| check(bound, BinaryOp::Gte, BinaryOp::Gt));
    let upper_check = upper.map(|bound| check(bound, BinaryOp::Lte, BinaryOp::Lt));
    fold(BinaryOp::And, lower_check.into_iter().chain(upper_check))
        .unwrap_or_else(|| ScalarExpression::binary(BinaryOp::Gte, element, neg_infinity))
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{ColumnName, ColumnRef, ScalarExpression, SqlType};

    use super::{
        BoundFlags, ConstRange, MalformedRangeDetail, RangeBound, RangeBuildError, RangeError,
        RangeText, RangeType, containment, make_range, parse_range_text,
    };
    use crate::lower::temporal::TemporalValue;
    use crate::temporal::{SessionSettings, TemporalError};

    /// The range that `PostgreSQL` range text with `range_type` bounds denotes, before
    /// [`make_range`] checks and canonicalizes it.
    fn range(range_type: RangeType, text: &str) -> ConstRange {
        let parsed = parse_range_text(text).expect("range text");
        let RangeText::Bounds { lower, upper, flags } = parsed else { return ConstRange::Empty };
        let subtype = range_type.temporal_subtype();
        let session = SessionSettings::default();
        let bound = |text: Option<String>, inclusive| {
            let value = TemporalValue::parse(subtype, &text?, &session).expect("bound");
            Some(RangeBound { value, inclusive })
        };
        let lower = bound(lower, flags.lower_inclusive);
        ConstRange::Bounded { lower, upper: bound(upper, flags.upper_inclusive) }
    }

    fn made(range_type: RangeType, text: &str) -> Result<ConstRange, RangeBuildError> {
        let ConstRange::Bounded { lower, upper } = range(range_type, text) else {
            panic!("bounded range text {text}")
        };
        make_range(range_type, lower, upper)
    }

    fn bounds(lower: Option<&str>, upper: Option<&str>, flags: &str) -> RangeText {
        RangeText::Bounds {
            lower: lower.map(str::to_owned),
            upper: upper.map(str::to_owned),
            flags: BoundFlags::parse(flags).expect("valid flags"),
        }
    }

    #[test]
    fn parses_range_text_and_rejects_malformed_text_like_postgres_range_parse() {
        let cases = [
            ("[2026-11-01,2026-11-08)", Ok(bounds(Some("2026-11-01"), Some("2026-11-08"), "[)"))),
            ("  (a,b]  ", Ok(bounds(Some("a"), Some("b"), "(]"))),
            ("[ a , b ]", Ok(bounds(Some(" a "), Some(" b "), "[]"))),
            ("(,)", Ok(bounds(None, None, "()"))),
            ("[,b)", Ok(bounds(None, Some("b"), "[)"))),
            ("[\"a,b\",\"c\"\"d\")", Ok(bounds(Some("a,b"), Some("c\"d"), "[)"))),
            ("[a\\,b,c\\)]", Ok(bounds(Some("a,b"), Some("c)"), "[]"))),
            ("[\"\",x)", Ok(bounds(Some(""), Some("x"), "[)"))),
            ("empty", Ok(RangeText::Empty)),
            (" EmPtY \t", Ok(RangeText::Empty)),
            ("2026-11-03", Err(MalformedRangeDetail::MissingLeftBracket)),
            ("", Err(MalformedRangeDetail::MissingLeftBracket)),
            ("empty x", Err(MalformedRangeDetail::JunkAfterEmpty)),
            ("emptyx", Err(MalformedRangeDetail::JunkAfterEmpty)),
            ("[a)", Err(MalformedRangeDetail::MissingComma)),
            ("[a,b", Err(MalformedRangeDetail::UnexpectedEnd)),
            ("[a,b,c)", Err(MalformedRangeDetail::TooManyCommas)),
            ("[a,b) x", Err(MalformedRangeDetail::JunkAfterRightBracket)),
            ("[\"a,b)", Err(MalformedRangeDetail::UnexpectedEnd)),
            ("[a\\", Err(MalformedRangeDetail::UnexpectedEnd)),
        ];
        for (input, expected) in cases {
            assert_eq!(parse_range_text(input), expected, "input {input:?}");
        }
    }

    #[test]
    fn parses_bound_flags_like_postgres_range_parse_flags() {
        let lower_exclusive = BoundFlags { lower_inclusive: false, upper_inclusive: true };
        for (flags, expected) in [("[)", BoundFlags::DEFAULT), ("(]", lower_exclusive)] {
            assert_eq!(BoundFlags::parse(flags), Ok(expected), "flags {flags:?}");
        }
        for invalid in ["", "[", "[)]", "{}", "])", "[ )"] {
            let error = RangeError::InvalidBoundFlags { flags: invalid.to_owned() };
            assert_eq!(BoundFlags::parse(invalid), Err(error));
        }
    }

    #[test]
    fn canonicalizes_dateranges_to_half_open_form_and_overflows_past_the_last_date() {
        let cases = [
            ("[2026-11-01,2026-11-01]", "[2026-11-01,2026-11-02)"),
            ("(2026-11-01,2026-11-02]", "[2026-11-02,2026-11-03)"),
            ("(2026-11-01,2026-11-01]", "empty"),
            ("(2026-11-01,2026-11-02)", "empty"),
            ("(-infinity,infinity]", "(-infinity,infinity]"),
            ("(,2026-11-01]", "(,2026-11-02)"),
        ];
        for (text, expected) in cases {
            let canonical = made(RangeType::DateRange, text).expect("valid daterange");
            assert_eq!(canonical, range(RangeType::DateRange, expected), "{text}");
        }
        assert!(matches!(
            made(RangeType::DateRange, "(5874897-12-31,)"),
            Err(RangeBuildError::Temporal(TemporalError::OutOfRange { ty: SqlType::Date, .. }))
        ));
    }

    #[test]
    fn keeps_continuous_ranges_and_detects_empty_and_reversed_bounds() {
        let made = |text| made(RangeType::TstzRange, text);
        let non_empty = [
            "[2000-01-01 12:00+00,2000-01-01 12:00+00]",
            "(2000-01-01 00:00+00,2000-01-01 12:00+00)",
        ];
        for text in non_empty {
            assert!(matches!(made(text), Ok(ConstRange::Bounded { .. })), "{text}");
        }
        assert!(matches!(made("(2000-01-01 12:00+00,2000-01-01 12:00+00]"), Ok(ConstRange::Empty)));
        let reversed_bounds =
            ["[2000-01-01 12:00+00,2000-01-01 00:00+00]", "[infinity,2000-01-01 12:00+00)"];
        for text in reversed_bounds {
            let reversed = made(text);
            assert!(matches!(reversed, Err(RangeBuildError::Range(RangeError::LowerAboveUpper))));
        }
    }

    #[test]
    fn lowers_containment_to_null_preserving_comparisons() {
        let element = ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new("d")));
        let cases = [
            ("[2026-11-01,2026-11-08)", "(d >= DATE '2026-11-01') AND (d < DATE '2026-11-08')"),
            ("(2026-11-01,2026-11-08]", "(d > DATE '2026-11-01') AND (d <= DATE '2026-11-08')"),
            ("[2026-11-01,)", "d >= DATE '2026-11-01'"),
            ("(,2026-11-08)", "d < DATE '2026-11-08'"),
            ("(,)", "d >= DATE '-infinity'"),
            ("empty", "d < DATE '-infinity'"),
        ];
        for (text, expected) in cases {
            let range = range(RangeType::DateRange, text);
            let lowered =
                containment(element.clone(), range, RangeType::DateRange.temporal_subtype());
            assert_eq!(lowered.to_string(), expected);
        }
    }
}
