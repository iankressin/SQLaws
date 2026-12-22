use std::str::FromStr;

use sqlws_ir::{ColumnType, LawName, NumericTypmod, SqlType};
use sqlws_laws::{OutputContract, Param};

use super::{Cursor, DIRECTIVE_WHITESPACE, GrammarError, Token};

impl Cursor<'_> {
    pub(super) fn output(
        &mut self,
        law: &LawName,
        options: &[Param],
    ) -> Result<OutputContract, GrammarError> {
        if let Some(key) = self.option_key() {
            if key != OutputContract::WIDTH_KEY {
                return Err(GrammarError::UnknownOption { law: law.clone(), key: key.to_owned() });
            }
            let width = self.integer().filter(|n| *n > 0).ok_or(GrammarError::InvalidWidth)?;
            return Ok(OutputContract::Width(width));
        }

        let mut names = Vec::new();
        let mut typed = Vec::new();
        loop {
            let name = self.column()?;
            match self.output_type()? {
                Some(ty) if names.is_empty() => typed.push((name, ty)),
                None if typed.is_empty() => names.push(name),
                Some(_) | None => return Err(GrammarError::MixedOutputTypes),
            }
            let rest = self.rest;
            if !self.eat(Token::Comma) {
                break;
            }
            if !options.is_empty() && self.option_key().is_some() {
                self.rest = rest;
                break;
            }
        }
        if typed.is_empty() {
            Ok(OutputContract::Names(names))
        } else {
            Ok(OutputContract::Typed(typed))
        }
    }

    fn output_type(&mut self) -> Result<Option<ColumnType>, GrammarError> {
        if !self.rest.starts_with(DIRECTIVE_WHITESPACE) {
            return Ok(None);
        }
        self.skip_whitespace();
        let Some(word) = self.bare_word() else { return Ok(None) };
        let ty = match word.to_ascii_lowercase().as_str() {
            "int" | "integer" | "bigint" | "int8" | "smallint" | "int2" | "int4" => SqlType::Int,
            "bool" | "boolean" => SqlType::Bool,
            "varchar" if self.eat(Token::Open) => {
                return Err(GrammarError::UnsupportedVarcharLength);
            }
            "text" | "varchar" => SqlType::Text,
            "date" => SqlType::Date,
            "timestamp" => SqlType::Timestamp,
            "timestamptz" => SqlType::TimestampTz,
            "numeric" | "decimal" => return Ok(Some(ColumnType::numeric(self.numeric_typmod()?))),
            _ => return Err(GrammarError::UnsupportedOutputType(word.to_owned())),
        };
        Ok(Some(ty.into()))
    }

    fn numeric_typmod(&mut self) -> Result<Option<NumericTypmod>, GrammarError> {
        if !self.eat(Token::Open) {
            return Ok(None);
        }
        let precision = self.integer().ok_or(GrammarError::InvalidPrecision)?;
        let scale = if self.eat(Token::Comma) {
            self.integer().ok_or(GrammarError::InvalidScale)?
        } else {
            0
        };
        self.token(Token::Close)?;
        Ok(Some(NumericTypmod::from_raw(precision, scale)?))
    }

    fn integer<T: FromStr>(&mut self) -> Option<T> {
        self.skip_whitespace();
        let end = self.rest.find([',', ')', ' ', '\t', '\n']).unwrap_or(self.rest.len());
        let (number, rest) = self.rest.split_at_checked(end)?;
        self.rest = rest;
        if number.starts_with('+') {
            return None;
        }
        number.parse().ok()
    }
}
