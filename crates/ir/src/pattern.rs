use std::collections::BTreeSet;

use crate::BinaryOp;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PatternCase {
    Sensitive,
    Insensitive,
}

impl BinaryOp {
    #[must_use]
    pub const fn pattern_case(self) -> Option<PatternCase> {
        match self {
            Self::Like => Some(PatternCase::Sensitive),
            Self::ILike => Some(PatternCase::Insensitive),
            Self::Eq
            | Self::Neq
            | Self::Lt
            | Self::Lte
            | Self::Gt
            | Self::Gte
            | Self::TextBefore
            | Self::And
            | Self::Or
            | Self::Add
            | Self::Sub
            | Self::Div(_)
            | Self::Rem
            | Self::Coalesce
            | Self::NullIf => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Token {
    Literal(char),
    One,
    Many,
}

#[derive(Clone, Debug)]
pub struct TextPattern {
    tokens: Vec<Token>,
    case: PatternCase,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct PatternState(BTreeSet<usize>);

impl PatternState {
    #[must_use]
    pub fn active_positions(&self) -> usize {
        self.0.len()
    }
}

impl TextPattern {
    #[must_use]
    pub fn literal(word: &str) -> Self {
        Self { tokens: word.chars().map(Token::Literal).collect(), case: PatternCase::Sensitive }
    }

    #[must_use]
    pub fn parse(case: PatternCase, source: &str) -> Option<Self> {
        if (case == PatternCase::Insensitive && !source.is_ascii()) || source.contains('\0') {
            return None;
        }
        let mut chars = source.chars();
        let mut tokens = Vec::new();
        while let Some(letter) = chars.next() {
            let token = match letter {
                '%' if tokens.last() == Some(&Token::Many) => continue,
                '%' => Token::Many,
                '_' => Token::One,
                '\\' => Token::Literal(case.fold(chars.next()?)),
                c => Token::Literal(case.fold(c)),
            };
            tokens.push(token);
        }
        Some(Self { tokens, case })
    }

    #[must_use]
    pub fn distinguished_letters(&self) -> BTreeSet<char> {
        let mut letters = BTreeSet::new();
        for token in &self.tokens {
            let Token::Literal(c) = *token else { continue };
            letters.insert(c);
            if self.case == PatternCase::Sensitive {
                continue;
            }
            letters.insert(c.to_ascii_uppercase());
            if c == 'i' {
                letters.insert('İ');
            }
            if c == 'k' {
                letters.insert('\u{212a}');
            }
        }
        letters
    }

    #[must_use]
    pub fn start(&self) -> PatternState {
        let mut state = PatternState::default();
        self.enter(&mut state, 0);
        state
    }

    fn enter(&self, state: &mut PatternState, position: usize) {
        state.0.insert(position);
        if self.tokens.get(position) == Some(&Token::Many) {
            state.0.insert(position + 1);
        }
    }

    #[must_use]
    pub fn advance(&self, state: &PatternState, letter: char) -> PatternState {
        let mut next = PatternState::default();
        let folded = self.case.fold(letter);
        for &index in &state.0 {
            match self.tokens.get(index) {
                Some(Token::Many) => self.enter(&mut next, index),
                Some(Token::One) => self.enter(&mut next, index + 1),
                Some(Token::Literal(c)) if *c == folded => self.enter(&mut next, index + 1),
                Some(Token::Literal(_)) | None => {}
            }
        }
        next
    }

    #[must_use]
    pub fn accepts(&self, state: &PatternState) -> bool {
        state.0.contains(&self.tokens.len())
    }

    #[must_use]
    pub fn matches(&self, word: &str) -> bool {
        let end = word.chars().fold(self.start(), |state, c| self.advance(&state, c));
        self.accepts(&end)
    }
}

impl PatternCase {
    // PostgreSQL: In builtin C.UTF-8 the two non-ASCII letters with ASCII simple lowercase mappings
    // are capital dotted I and the Kelvin sign. ILIKE patterns here contain only ASCII.
    fn fold(self, c: char) -> char {
        match self {
            Self::Sensitive => c,
            Self::Insensitive => match c {
                'İ' => 'i',
                '\u{212a}' => 'k',
                other => other.to_ascii_lowercase(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PatternCase, TextPattern};

    #[test]
    fn text_patterns_match_whole_strings_counting_unicode_characters() {
        for (pattern, word, expected) in [
            ("", "", true),
            ("", "x", false),
            ("%", "", true),
            ("_%", "", false),
            ("_", "é", true),
            ("_", "e\u{301}", false),
            ("_", "😀", true),
            ("_%_", "\n\r", true),
            ("a%b_c", "abc", false),
            ("a%%b_c", "abbc", true),
            ("%ab%abc", "abababc", true),
            (r"\%\_\\", "%_\\", true),
            (r"\_", "A", false),
            ("k", "\u{212a}", false),
        ] {
            let compiled = TextPattern::parse(PatternCase::Sensitive, pattern).unwrap();
            assert_eq!(compiled.matches(word), expected, "{pattern:?} against {word:?}");
        }
        assert!(TextPattern::parse(PatternCase::Sensitive, "\\").is_none());
    }

    #[test]
    fn text_patterns_fold_ascii_patterns_using_builtin_c_utf8() {
        let parse = |source| TextPattern::parse(PatternCase::Insensitive, source);
        for word in ["ik", "iK", "İk", "İ\u{212a}", "IK"] {
            assert!(parse("Ik").unwrap().matches(word));
        }
        assert!(!parse("i").unwrap().matches("ı"));
        assert!(!parse("ss").unwrap().matches("ß"));
        assert!(parse("é").is_none());
    }
}
