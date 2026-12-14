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
    use sqlparser::dialect::GenericDialect;
    use sqlparser::tokenizer::{Location, Span, Tokenizer};

    use super::{TextSpan, from_byte_range, from_sqlparser_span};

    fn slice_span(sql: &str, span: TextSpan) -> &str {
        &sql[span.offset..span.offset + span.len]
    }

    #[test]
    fn from_byte_range_handles_normal_empty_and_inverted_ranges() {
        assert_eq!(from_byte_range(3..8), TextSpan { offset: 3, len: 5 });
        assert_eq!(from_byte_range(4..4), TextSpan { offset: 4, len: 0 });
        assert_eq!(
            from_byte_range(std::ops::Range { start: 9, end: 2 }),
            TextSpan { offset: 9, len: 0 }
        );
    }

    #[test]
    fn from_sqlparser_span_rejects_empty_inverted_and_out_of_bounds_spans() {
        let sql = "SELECT 1";
        assert_eq!(from_sqlparser_span(sql, Span::empty()), None);
        assert_eq!(
            from_sqlparser_span(sql, Span::new(Location::new(0, 1), Location::new(1, 2))),
            None
        );
        assert_eq!(
            from_sqlparser_span(sql, Span::new(Location::new(1, 0), Location::new(1, 2))),
            None
        );
        assert_eq!(
            from_sqlparser_span(sql, Span::new(Location::new(1, 5), Location::new(1, 2))),
            None
        );
        assert_eq!(
            from_sqlparser_span(sql, Span::new(Location::new(1, 1), Location::new(2, 1))),
            None
        );
        assert_eq!(
            from_sqlparser_span(sql, Span::new(Location::new(1, 1), Location::new(1, 99))),
            None
        );
    }

    #[test]
    fn from_sqlparser_span_maps_single_line_and_eof_locations() {
        let sql = "SELECT 1";
        let select_span = Span::new(Location::new(1, 1), Location::new(1, 7));
        let select = from_sqlparser_span(sql, select_span).expect("SELECT span should resolve");
        assert_eq!(select, TextSpan { offset: 0, len: 6 });
        assert_eq!(slice_span(sql, select), "SELECT");

        let lit_span = Span::new(Location::new(1, 8), Location::new(1, 9));
        let lit = from_sqlparser_span(sql, lit_span).expect("EOF-terminated span should resolve");
        assert_eq!(lit, TextSpan { offset: 7, len: 1 });
        assert_eq!(slice_span(sql, lit), "1");

        let empty_eof = Span::new(Location::new(1, 1), Location::new(1, 1));
        assert_eq!(from_sqlparser_span("", empty_eof), Some(TextSpan { offset: 0, len: 0 }));
    }

    #[test]
    fn from_sqlparser_span_handles_crlf_and_multibyte_utf8() {
        let sql = "SELECT 'café', '🦀'\r\nFROM orders";
        let tokens = Tokenizer::new(&GenericDialect, sql)
            .tokenize_with_location()
            .expect("SQL should tokenize");

        let cafe_tok = tokens
            .iter()
            .find(|tok| tok.to_string() == "'café'")
            .expect("UTF-8 string literal token should exist");
        let cafe_span = from_sqlparser_span(sql, cafe_tok.span).expect("cafe span should resolve");
        assert_eq!(slice_span(sql, cafe_span), "'café'");
        assert_eq!(cafe_span.len, 7);

        let crab_tok = tokens
            .iter()
            .find(|tok| tok.to_string() == "'🦀'")
            .expect("emoji string literal token should exist");
        let crab_span = from_sqlparser_span(sql, crab_tok.span).expect("emoji span should resolve");
        assert_eq!(slice_span(sql, crab_span), "'🦀'");
        assert_eq!(crab_span.len, 6);

        let orders_tok = tokens
            .iter()
            .find(|tok| tok.to_string() == "orders")
            .expect("orders identifier token should exist");
        let orders_span = from_sqlparser_span(sql, orders_tok.span)
            .expect("orders span after CRLF should resolve");
        assert_eq!(slice_span(sql, orders_span), "orders");
    }

    #[test]
    fn from_sqlparser_span_handles_multiline_crlf_utf8_span() {
        let sql = "SELECT order_id\r\nFROM orders\r\nWHERE note = 'café'\r\n";
        let multiline_span =
            from_sqlparser_span(sql, Span::new(Location::new(2, 6), Location::new(3, 20)))
                .expect("multiline crlf span should resolve");
        assert_eq!(multiline_span, TextSpan { offset: 22, len: 28 });
        assert_eq!(slice_span(sql, multiline_span), "orders\r\nWHERE note = 'café'");
    }
}
