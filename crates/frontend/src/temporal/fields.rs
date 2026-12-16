use super::keywords;

const MAX_FIELDS: usize = 25;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum FieldKind {
    Number,
    Word,
    Date,
    Time,
    SignedNumber,
    SignedWord,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Field {
    pub(super) kind: FieldKind,
    pub(super) text: String,
}

/// `PostgreSQL` copies fields into a fixed buffer: the field texts plus one terminator each
/// must fit, which caps the input length.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) struct FieldBuffer {
    bytes: usize,
}

impl FieldBuffer {
    pub(super) const DATE: Self = Self { bytes: 129 };
    pub(super) const TIMESTAMP: Self = Self { bytes: 153 };
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) struct MalformedInput;

struct Scanner<'a> {
    bytes: &'a [u8],
    position: usize,
}

/// Splits a date/time literal into lower-cased fields, classified by their leading character
/// and the punctuation they embed.
pub(super) fn split_fields(input: &str, buffer: FieldBuffer) -> Result<Vec<Field>, MalformedInput> {
    let mut scanner = Scanner { bytes: input.as_bytes(), position: 0 };
    let mut fields = Vec::new();
    while let Some(byte) = scanner.peek() {
        if is_c_space(byte) {
            scanner.position += 1;
            continue;
        }
        if fields.len() >= MAX_FIELDS {
            return Err(MalformedInput);
        }
        if is_skippable_punctuation(byte) {
            scanner.position += 1;
            continue;
        }
        fields.push(scanner.field(byte)?);
    }
    let used: usize = fields.iter().map(|field| field.text.len() + 1).sum();
    if used > buffer.bytes {
        return Err(MalformedInput);
    }
    Ok(fields)
}

const fn is_c_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
}

const fn is_skippable_punctuation(byte: u8) -> bool {
    byte.is_ascii_punctuation() && !matches!(byte, b'.' | b'+' | b'-')
}

const fn is_zone_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'/' | b'_' | b'.' | b':')
}

impl Scanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn next_is(&self, accept: impl Fn(u8) -> bool) -> bool {
        self.peek().is_some_and(accept)
    }

    fn take_while(&mut self, text: &mut String, accept: impl Fn(u8) -> bool) {
        while self.next_is(&accept) {
            self.take_one(text);
        }
    }

    fn take_one(&mut self, text: &mut String) {
        if let Some(byte) = self.peek() {
            text.push(char::from(byte.to_ascii_lowercase()));
            self.position += 1;
        }
    }

    fn field(&mut self, first: u8) -> Result<Field, MalformedInput> {
        let mut text = String::new();
        let kind = match first {
            b'0'..=b'9' => self.digit_field(&mut text),
            b'.' => self.fraction_field(&mut text),
            b'a'..=b'z' | b'A'..=b'Z' => self.word_field(&mut text),
            b'+' | b'-' => self.signed_field(&mut text)?,
            _ => return Err(MalformedInput),
        };
        Ok(Field { kind, text })
    }

    fn digit_field(&mut self, text: &mut String) -> FieldKind {
        self.take_while(text, |byte| byte.is_ascii_digit());
        match self.peek() {
            Some(b':') => {
                self.take_while(text, |byte| byte.is_ascii_digit() || matches!(byte, b':' | b'.'));
                FieldKind::Time
            }
            Some(delimiter @ (b'-' | b'/' | b'.')) => self.delimited_date(text, delimiter),
            Some(_) | None => FieldKind::Number,
        }
    }

    fn delimited_date(&mut self, text: &mut String, delimiter: u8) -> FieldKind {
        self.take_one(text);
        if !self.next_is(|byte| byte.is_ascii_digit()) {
            self.take_while(text, |byte| byte.is_ascii_alphanumeric() || byte == delimiter);
            return FieldKind::Date;
        }
        self.take_while(text, |byte| byte.is_ascii_digit());
        if self.peek() == Some(delimiter) {
            self.take_while(text, |byte| byte.is_ascii_digit() || byte == delimiter);
            return FieldKind::Date;
        }
        if delimiter == b'.' { FieldKind::Number } else { FieldKind::Date }
    }

    fn fraction_field(&mut self, text: &mut String) -> FieldKind {
        self.take_one(text);
        self.take_while(text, |byte| byte.is_ascii_digit());
        FieldKind::Number
    }

    fn word_field(&mut self, text: &mut String) -> FieldKind {
        self.take_while(text, |byte| byte.is_ascii_alphabetic());
        let continues_as_date = match self.peek() {
            Some(b'-' | b'/' | b'.') => true,
            Some(byte) if byte == b'+' || byte.is_ascii_digit() => keywords::lookup(text).is_none(),
            Some(_) | None => false,
        };
        if !continues_as_date {
            return FieldKind::Word;
        }
        self.take_one(text);
        self.take_while(text, is_zone_name_byte);
        FieldKind::Date
    }

    fn signed_field(&mut self, text: &mut String) -> Result<FieldKind, MalformedInput> {
        self.take_one(text);
        while self.next_is(is_c_space) {
            self.position += 1;
        }
        if self.next_is(|byte| byte.is_ascii_digit()) {
            self.take_while(text, |byte| {
                byte.is_ascii_digit() || matches!(byte, b':' | b'.' | b'-')
            });
            return Ok(FieldKind::SignedNumber);
        }
        if self.next_is(|byte| byte.is_ascii_alphabetic()) {
            self.take_while(text, |byte| byte.is_ascii_alphabetic());
            return Ok(FieldKind::SignedWord);
        }
        Err(MalformedInput)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_iso_timestamps_month_and_zone_names_and_dotted_numbers() {
        use FieldKind::{Date, Number, SignedNumber, SignedWord, Time, Word};
        let cases: [(&str, &[(FieldKind, &str)]); 6] = [
            (
                "2026-11-01T10:00:00.5+05:30",
                &[
                    (Date, "2026-11-01"),
                    (Word, "t"),
                    (Time, "10:00:00.5"),
                    (SignedNumber, "+05:30"),
                ],
            ),
            ("Nov-01-2026 America/New_York", &[(Date, "nov-01-2026"), (Date, "america/new_york")]),
            ("J2451545 - infinity", &[(Word, "j"), (Number, "2451545"), (SignedWord, "-infinity")]),
            ("2026.305", &[(Number, "2026.305")]),
            ("2026.11.01", &[(Date, "2026.11.01")]),
            (".5", &[(Number, ".5")]),
        ];
        for (input, expected) in cases {
            let fields = split_fields(input, FieldBuffer::TIMESTAMP).unwrap();
            let found: Vec<_> =
                fields.iter().map(|field| (field.kind, field.text.as_str())).collect();
            assert_eq!(found, expected, "{input}");
        }
    }

    #[test]
    fn rejects_stray_bytes_and_overlong_input() {
        for input in
            ["2026-11-01 \u{e9}".to_owned(), "+".to_owned(), "1 ".repeat(26), "1".repeat(153)]
        {
            assert_eq!(
                split_fields(&input, FieldBuffer::TIMESTAMP),
                Err(MalformedInput),
                "{input}"
            );
        }
    }
}
