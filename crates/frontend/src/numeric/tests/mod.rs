use std::fmt::Display;
use std::mem::discriminant;

use sqlws_ir::NumericTypmod;

use super::{IntegerTarget, NumericError, apply_typmod, cast_numeric_to_integer, parse_numeric};
use crate::tsv;

/// Outcome `PostgreSQL` 16 recorded for one input.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Expect {
    /// Canonical text of the value, as `trim_scale(...)::text` prints it.
    V(&'static str),
    /// Length and FNV-1a hash of the canonical text of a value too long to spell out.
    Digest(usize, u64),
    Syntax,
    Overflow,
    /// Any other error, as `PostgreSQL`'s message and detail joined by `": "`.
    Error(&'static str),
}

type Case = (String, Expect);

const INTEGER_TARGETS: [IntegerTarget; 3] =
    [IntegerTarget::SmallInt, IntegerTarget::Int, IntegerTarget::BigInt];

impl Expect {
    fn parse(token: &'static str) -> Self {
        if let Some(message) = token.strip_prefix("error ") {
            return Self::Error(message);
        }
        if let Some(digest) = token.strip_prefix("digest ") {
            let (len, hash) =
                digest.split_once(' ').unwrap_or_else(|| panic!("bad digest {token:?}"));
            let hash = hash.strip_prefix("0x").unwrap_or_else(|| panic!("bad hash {hash:?}"));
            let hash = u64::from_str_radix(&hash.replace('_', ""), 16)
                .unwrap_or_else(|_| panic!("bad hexadecimal {hash:?}"));
            return Self::Digest(tsv::number(len), hash);
        }
        match token {
            "syntax" => Self::Syntax,
            "overflow" => Self::Overflow,
            text => Self::V(text),
        }
    }
}

fn recorded_cases() -> Vec<Case> {
    tsv::rows(include_str!("pg16_cases.tsv"), ["input", "expected"])
        .into_iter()
        .map(|[input, expected]| (tsv::unescape(input), Expect::parse(expected)))
        .collect()
}

/// Cases whose input is `prefix + fill.repeat(count) + suffix`.
fn long_cases(table: &'static str) -> Vec<Case> {
    tsv::rows(table, ["prefix", "fill", "count", "suffix", "expected"])
        .into_iter()
        .map(|[prefix, fill, count, suffix, expected]| {
            let fill = tsv::unescape(fill).repeat(tsv::number(count));
            let input = format!("{}{fill}{}", tsv::unescape(prefix), tsv::unescape(suffix));
            (input, Expect::parse(expected))
        })
        .collect()
}

fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn expected_text(input: &str, expected: Expect) -> String {
    match expected {
        Expect::V(text) => format!("value {text}"),
        Expect::Digest(len, hash) => format!("value of {len} bytes hashing to {hash:#018x}"),
        Expect::Syntax => format!("error invalid input syntax for type numeric: \"{input}\""),
        Expect::Overflow => String::from("error value overflows numeric format"),
        Expect::Error(message) => format!("error {message}"),
    }
}

fn observed_text<T: Display>(result: Result<T, NumericError>, expected: Expect) -> String {
    match (result, expected) {
        (Ok(value), Expect::Digest(..)) => {
            let text = value.to_string();
            format!("value of {} bytes hashing to {:#018x}", text.len(), fnv1a(&text))
        }
        (Ok(value), _) => format!("value {value}"),
        (Err(error), _) => format!("error {error}"),
    }
}

fn abbreviate(text: &str) -> String {
    if text.len() <= 160 {
        return format!("{text:?}");
    }
    let head: String = text.chars().take(60).collect();
    let tail: String = text.chars().rev().take(60).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{head:?}…{tail:?} ({} bytes)", text.len())
}

fn mismatch<T: Display>(
    label: &str,
    input: &str,
    result: Result<T, NumericError>,
    expected: Expect,
) -> Option<String> {
    let want = expected_text(input, expected);
    let got = observed_text(result, expected);
    (got != want).then(|| {
        format!(
            "{} {label}: expected {}, got {}",
            abbreviate(input),
            abbreviate(&want),
            abbreviate(&got)
        )
    })
}

fn assert_no_mismatches<C>(cases: &[C], mismatch_of: impl Fn(&C) -> Option<String>) {
    let mismatches: Vec<String> = cases.iter().filter_map(mismatch_of).collect();
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}

fn as_numeric((input, expected): &Case) -> Option<String> {
    mismatch("as numeric", input, parse_numeric(input), *expected)
}

#[test]
fn parses_like_postgres_16() {
    assert_no_mismatches(&recorded_cases(), as_numeric);
}

#[test]
fn long_decimal_inputs_hit_postgres_16_digit_limits() {
    assert_no_mismatches(&long_cases(include_str!("pg16_long_decimal_cases.tsv")), as_numeric);
}

#[test]
fn long_hexadecimal_inputs_hit_postgres_16_digit_limits() {
    assert_no_mismatches(&long_cases(include_str!("pg16_long_hexadecimal_cases.tsv")), as_numeric);
}

#[test]
fn long_octal_inputs_hit_postgres_16_digit_limits() {
    assert_no_mismatches(&long_cases(include_str!("pg16_long_octal_cases.tsv")), as_numeric);
}

#[test]
fn long_binary_inputs_hit_postgres_16_digit_limits() {
    assert_no_mismatches(&long_cases(include_str!("pg16_long_binary_cases.tsv")), as_numeric);
}

#[test]
fn typmods_round_and_overflow_like_postgres_16() {
    let table = include_str!("pg16_typmod_cases.tsv");
    let cases: Vec<(String, u16, i16, Expect)> =
        tsv::rows(table, ["input", "precision", "scale", "expected"])
            .into_iter()
            .map(|[input, precision, scale, expected]| {
                let expected = Expect::parse(expected);
                (tsv::unescape(input), tsv::number(precision), tsv::number(scale), expected)
            })
            .collect();
    assert!(cases.iter().any(|case| case.3 == Expect::V("NaN")));
    assert_no_mismatches(&cases, |(input, precision, scale, expected)| {
        let typmod = NumericTypmod::new(*precision, *scale).expect("a valid typmod");
        let result = parse_numeric(input).and_then(|value| apply_typmod(&value, typmod));
        mismatch(&format!("as numeric({precision},{scale})"), input, result, *expected)
    });
}

#[test]
fn integer_casts_round_and_overflow_like_postgres_16() {
    let target = |name: &str| {
        let target = INTEGER_TARGETS.into_iter().find(|target| target.to_string() == name);
        target.unwrap_or_else(|| panic!("unknown integer target {name:?}"))
    };
    let cases: Vec<(String, IntegerTarget, Expect)> =
        tsv::rows(include_str!("pg16_integer_cases.tsv"), ["input", "target", "expected"])
            .into_iter()
            .map(|[input, name, expected]| {
                (tsv::unescape(input), target(name), Expect::parse(expected))
            })
            .collect();
    for target in INTEGER_TARGETS {
        assert!(cases.iter().any(|case| case.1 == target));
    }
    assert_no_mismatches(&cases, |(input, target, expected)| {
        let result =
            parse_numeric(input).and_then(|value| cast_numeric_to_integer(&value, *target));
        mismatch(&format!("as numeric::{target}"), input, result, *expected)
    });
}

#[test]
fn recorded_cases_cover_every_outcome() {
    let cases = recorded_cases();
    assert!(cases.len() >= 200);
    let kinds: Vec<_> = cases.iter().map(|(_, expected)| discriminant(expected)).collect();
    for kind in [Expect::V(""), Expect::Digest(0, 0), Expect::Syntax, Expect::Overflow] {
        assert!(kinds.contains(&discriminant(&kind)), "no main case like {kind:?}");
    }
    for special in ["NaN", "Infinity", "-Infinity"] {
        assert!(cases.iter().any(|(_, expected)| *expected == Expect::V(special)));
    }
}

#[test]
fn syntax_errors_keep_the_raw_input() {
    let error = parse_numeric(" 1_ ").expect_err("a trailing underscore");
    assert_eq!(error, NumericError::InvalidSyntax { input: String::from(" 1_ ") });
}
