use ls_types::{Position, Range};
use sqlws_frontend::TextSpan;

#[must_use]
pub fn range(text: &str, span: TextSpan) -> Option<Range> {
    let end = span.offset.checked_add(span.len)?;
    Some(Range::new(position(text, span.offset)?, position(text, end)?))
}

fn position(text: &str, byte: usize) -> Option<Position> {
    for (number, (start, line)) in lines(text).enumerate() {
        let column = byte.checked_sub(start)?;
        if column <= line.len() {
            let units = line.get(..column)?.encode_utf16().count();
            return Some(Position::new(u32::try_from(number).ok()?, u32::try_from(units).ok()?));
        }
    }
    None
}

#[must_use]
pub fn offset(text: &str, position: Position) -> Option<usize> {
    let (start, line) = lines(text).nth(usize::try_from(position.line).ok()?)?;
    let mut units = usize::try_from(position.character).ok()?;
    for (byte, ch) in line.char_indices() {
        if units == 0 {
            return start.checked_add(byte);
        }
        units = units.checked_sub(ch.len_utf16())?;
    }
    start.checked_add(line.len())
}

fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut next_start = Some(0);
    std::iter::from_fn(move || {
        let start = next_start.take()?;
        let rest = text.get(start..)?;
        let Some(len) = rest.find(['\r', '\n']) else {
            return Some((start, rest));
        };
        let (line, ending) = rest.split_at_checked(len)?;
        let width = if ending.starts_with("\r\n") { 2 } else { 1 };
        next_start = Some(start + len + width);
        Some((start, line))
    })
}
