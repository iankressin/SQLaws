use ls_types::{Position, Range};
use sqlws_frontend::TextSpan;

#[must_use]
pub fn range(text: &str, span: TextSpan) -> Option<Range> {
    Cursor::default().range(text, span)
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cursor {
    byte: usize,
    position: Position,
}

impl Cursor {
    pub(crate) fn range(&mut self, text: &str, span: TextSpan) -> Option<Range> {
        let start = self.advance(text, span.offset)?;
        *self = start.advance(text, span.offset.checked_add(span.len)?)?;
        Some(Range::new(start.position, self.position))
    }

    fn advance(self, text: &str, byte: usize) -> Option<Self> {
        let segment = text.get(self.byte..byte)?;
        if segment.ends_with('\r') && text.get(byte..)?.starts_with('\n') {
            return None;
        }
        let mut position = self.position;
        for (offset, line) in lines(segment) {
            if offset != 0 {
                position.line = position.line.checked_add(1)?;
                position.character = 0;
            }
            let units = u32::try_from(line.encode_utf16().count()).ok()?;
            position.character = position.character.checked_add(units)?;
        }
        Some(Self { byte, position })
    }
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
