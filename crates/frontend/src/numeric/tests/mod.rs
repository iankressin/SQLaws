use std::fmt::Display;

use sqlws_ir::NumericTypmod;

use super::{IntegerTarget, NumericError, apply_typmod, cast_numeric_to_integer, parse_numeric};
use crate::tsv;

/// An input and the outcome `PostgreSQL` 16 recorded for it: the canonical value text (as
/// `trim_scale(...)::text` prints it), `syntax`, `overflow`, `error <message>: <detail>`, or
/// `digest <len> <hash>`, the length and FNV-1a hash of a value text too long to spell out.
type Case = (String, &'static str);

const INTEGER_TARGETS: [IntegerTarget; 3] =
    [IntegerTarget::SmallInt, IntegerTarget::Int, IntegerTarget::BigInt];

fn recorded_cases() -> Vec<Case> {
    tsv::rows(include_str!("pg16_cases.tsv"), ["input", "expected"])
        .into_iter()
        .map(|[input, expected]| (tsv::unescape(input), expected))
        .collect()
}

/// Cases whose input is `prefix + fill.repeat(count) + suffix`.
fn long_cases(table: &'static str) -> Vec<Case> {
    tsv::rows(table, ["prefix", "fill", "count", "suffix", "expected"])
        .into_iter()
        .map(|[prefix, fill, count, suffix, expected]| {
            let fill = tsv::unescape(fill).repeat(tsv::number(count));
            (format!("{}{fill}{}", tsv::unescape(prefix), tsv::unescape(suffix)), expected)
        })
        .collect()
}

fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn expected_text(input: &str, token: &str) -> String {
    match token {
        "syntax" => format!("error invalid input syntax for type numeric: \"{input}\""),
        "overflow" => String::from("error value overflows numeric format"),
        _ if token.starts_with("error ") => token.to_owned(),
        _ if token.starts_with("digest ") => token.replace('_', ""),
        value => format!("value {value}"),
    }
}

fn observed_text<T: Display>(result: Result<T, NumericError>, token: &str) -> String {
    match result {
        Ok(value) if token.starts_with("digest ") => {
            let text = value.to_string();
            format!("digest {} {:#018x}", text.len(), fnv1a(&text))
        }
        Ok(value) => format!("value {value}"),
        Err(error) => format!("error {error}"),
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
    token: &str,
) -> Option<String> {
    let (want, got) = (expected_text(input, token), observed_text(result, token));
    (got != want).then(|| {
        let [input, want, got] = [input, &want, &got].map(abbreviate);
        format!("{input} {label}: expected {want}, got {got}")
    })
}

fn assert_no_mismatches<C>(cases: &[C], mismatch_of: impl Fn(&C) -> Option<String>) {
    let mismatches: Vec<String> = cases.iter().filter_map(mismatch_of).collect();
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}

fn as_numeric((input, token): &Case) -> Option<String> {
    mismatch("as numeric", input, parse_numeric(input), token)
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
    let header = ["input", "precision", "scale", "expected"];
    let rows = tsv::rows(include_str!("pg16_typmod_cases.tsv"), header);
    assert!(rows.iter().any(|row| row[3] == "NaN"));
    assert_no_mismatches(&rows, |[input, precision, scale, expected]| {
        let (input, precision, scale) =
            (tsv::unescape(input), tsv::number(precision), tsv::number(scale));
        let typmod = NumericTypmod::new(precision, scale).expect("a valid typmod");
        let result = parse_numeric(&input).and_then(|value| apply_typmod(&value, typmod));
        mismatch(&format!("as numeric({precision},{scale})"), &input, result, expected)
    });
}

#[test]
fn integer_casts_round_and_overflow_like_postgres_16() {
    let rows = tsv::rows(include_str!("pg16_integer_cases.tsv"), ["input", "target", "expected"]);
    for target in INTEGER_TARGETS {
        assert!(rows.iter().any(|row| row[1] == target.to_string()), "no {target} case");
    }
    assert_no_mismatches(&rows, |[input, name, expected]| {
        let target = INTEGER_TARGETS.into_iter().find(|target| target.to_string() == *name);
        let target = target.unwrap_or_else(|| panic!("unknown integer target {name:?}"));
        let input = tsv::unescape(input);
        let result =
            parse_numeric(&input).and_then(|value| cast_numeric_to_integer(&value, target));
        mismatch(&format!("as numeric::{target}"), &input, result, expected)
    });
}

#[test]
fn recorded_cases_cover_every_outcome() {
    let cases = recorded_cases();
    assert!(cases.len() >= 200);
    let tokens: Vec<&str> = cases.iter().map(|(_, token)| *token).collect();
    for outcome in ["syntax", "overflow", "NaN", "Infinity", "-Infinity"] {
        assert!(tokens.contains(&outcome), "no {outcome} case");
    }
    assert!(tokens.iter().any(|token| token.starts_with("digest ")), "no digest case");
}

#[test]
fn syntax_errors_keep_the_raw_input() {
    let error = parse_numeric(" 1_ ").expect_err("a trailing underscore");
    assert_eq!(error, NumericError::InvalidSyntax { input: String::from(" 1_ ") });
}
