use std::fmt;

/// A SQL condition as its author wrote it. A [`Host`](crate::Host) parses it.
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub struct SqlText(String);

#[derive(Debug, Clone, Copy, Eq, PartialEq, thiserror::Error)]
pub enum SqlTextError {
    #[error("cannot be empty")]
    Empty,
    #[error("cannot contain a NUL byte")]
    NulByte,
}

impl SqlText {
    /// # Errors
    /// Refuses text that is blank or contains a NUL byte.
    pub fn new(text: impl Into<String>) -> Result<Self, SqlTextError> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(SqlTextError::Empty);
        }
        if text.contains('\0') {
            return Err(SqlTextError::NulByte);
        }
        Ok(Self(text))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SqlText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{SqlText, SqlTextError};

    #[test]
    fn text_is_kept_as_written_unless_it_is_blank_or_holds_a_nul_byte() {
        let read = |text: &str| SqlText::new(text).map(|sql| sql.to_string());
        for text in ["a > 0", " \"Order ID\" <> 'x' ", "a\n> 0"] {
            assert_eq!(read(text), Ok(text.to_owned()));
        }
        for text in ["", " \t\n"] {
            assert_eq!(read(text), Err(SqlTextError::Empty), "{text:?}");
        }
        assert_eq!(read("a > 0\0"), Err(SqlTextError::NulByte));
    }
}
