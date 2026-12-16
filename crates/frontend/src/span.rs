use std::iter;
use std::ops::Range;

use sqlparser::tokenizer::{Location, Span};

use crate::error::FrontendError;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct TextSpan {
    pub offset: usize,
    pub len: usize,
}

#[doc = "Returns a structured error span or a reliable SQL parser location in UTF-8 bytes."]
#[must_use]
pub fn diagnostic_span(sql: &str, error: &FrontendError) -> Option<TextSpan> {
    let FrontendError::SqlParse { message } = error else {
        return error.span();
    };
    if message.ends_with(", found: EOF") {
        return Some(TextSpan { offset: sql.len(), len: 0 });
    }
    let (_, location) = message.rsplit_once(" at Line: ")?;
    let (line, column) = location.split_once(", Column: ")?;
    if !line.bytes().chain(column.bytes()).all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let location = Location::new(line.parse().ok()?, column.parse().ok()?);
    let offset = location_to_byte_offset(sql, location)?;
    let ch = sql.get(offset..)?.chars().next()?;
    if matches!(ch, '\r' | '\n') {
        return None;
    }
    Some(TextSpan { offset, len: ch.len_utf8() })
}

#[must_use]
pub(crate) fn from_byte_range(range: Range<usize>) -> TextSpan {
    TextSpan { offset: range.start, len: range.end.saturating_sub(range.start) }
}

#[must_use]
pub(crate) fn from_sqlparser_span(sql: &str, span: Span) -> Option<TextSpan> {
    let start = location_to_byte_offset(sql, span.start)?;
    let end = location_to_byte_offset(sql, span.end)?;
    Some(TextSpan { offset: start, len: end.checked_sub(start)? })
}

fn location_to_byte_offset(sql: &str, target: Location) -> Option<usize> {
    let line_index = usize::try_from(target.line.checked_sub(1)?).ok()?;
    let column_index = usize::try_from(target.column.checked_sub(1)?).ok()?;
    let mut line_starts =
        iter::once(0).chain(sql.match_indices('\n').map(|(newline, _)| newline + 1));
    let line_start = line_starts.nth(line_index)?;
    let line = sql.get(line_start..)?.split('\n').next()?;
    let mut char_offsets = line.char_indices().map(|(offset, _)| offset).chain([line.len()]);
    Some(line_start + char_offsets.nth(column_index)?)
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use sqlparser::dialect::GenericDialect;
    use sqlparser::tokenizer::{Location, Span, Tokenizer};

    use super::{TextSpan, from_byte_range, from_sqlparser_span};

    fn slice_span(sql: &str, span: TextSpan) -> &str {
        &sql[span.offset..span.offset + span.len]
    }

    #[test]
    fn from_byte_range_handles_normal_empty_and_inverted_ranges() {
        for (range, offset, len) in [(3..8, 3, 5), (4..4, 4, 0), (Range { start: 9, end: 2 }, 9, 0)]
        {
            assert_eq!(from_byte_range(range.clone()), TextSpan { offset, len }, "{range:?}");
        }
    }

    #[test]
    fn from_sqlparser_span_maps_lines_eof_and_multibyte_columns_and_rejects_bad_spans() {
        let multiline = "SELECT order_id\r\nFROM orders\r\nWHERE note = 'café'\r\n";
        let cases = [
            ("SELECT 1", (0, 0), (0, 0), None),
            ("SELECT 1", (0, 1), (1, 2), None),
            ("SELECT 1", (1, 0), (1, 2), None),
            ("SELECT 1", (1, 5), (1, 2), None),
            ("SELECT 1", (1, 1), (2, 1), None),
            ("SELECT 1", (1, 1), (1, 99), None),
            ("SELECT 1", (1, 1), (1, 7), Some((0, "SELECT"))),
            ("SELECT 1", (1, 8), (1, 9), Some((7, "1"))),
            ("", (1, 1), (1, 1), Some((0, ""))),
            (multiline, (2, 6), (3, 20), Some((22, "orders\r\nWHERE note = 'café'"))),
        ];
        for (sql, (start_line, start_column), (end_line, end_column), expected) in cases {
            let span = Span::new(
                Location::new(start_line, start_column),
                Location::new(end_line, end_column),
            );
            let found =
                from_sqlparser_span(sql, span).map(|found| (found.offset, slice_span(sql, found)));
            assert_eq!(found, expected, "{sql:?} {span:?}");
        }
    }

    #[test]
    fn from_sqlparser_span_handles_crlf_and_multibyte_utf8_tokens() {
        let sql = "SELECT 'café', '🦀'\r\nFROM orders";
        let tokens = Tokenizer::new(&GenericDialect, sql).tokenize_with_location().unwrap();
        for (text, len) in [("'café'", 7), ("'🦀'", 6), ("orders", 6)] {
            let token = tokens.iter().find(|token| token.to_string() == text).expect(text);
            let span = from_sqlparser_span(sql, token.span).expect(text);
            assert_eq!(span.len, len, "{text}");
            assert_eq!(slice_span(sql, span), text);
        }
    }
}
