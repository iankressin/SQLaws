use sqlparser::ast::{DataType, ExactNumberInfo, Ident};
use sqlparser::dialect::Dialect as ParserDialect;
use sqlparser::tokenizer::{Token, TokenWithSpan};
use sqlws_ir::{
    AggFunc, ColumnType, Decimal, NullPlacement, Numeric, NumericParseError, NumericTypmod,
    SortDirection, SqlType,
};

use super::{Dialect, IntegerInputs, NumericInputs, ValueRequirements, unsupported_at};
use crate::span::from_sqlparser_span;
use crate::{FrontendError, NumericError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Namespace {
    SearchPath,
    SingleCatalog,
}

#[derive(Clone, Copy)]
pub(super) enum Identifiers {
    PreserveQuoted { max_bytes: usize },
    FoldAll,
}

#[derive(Clone, Copy)]
pub(super) enum Placeholders {
    Numbered,
    Anonymous,
}

/// Opt in only when the lowering and the value model agree with the engine.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Extension {
    ExtendedStrings,
    ZeroOffset,
    ParameterLimit,
    JoinUsing,
    JoinForms,
    MaterializedCte,
    DerivedTables,
    ColumnAliasLists,
    Subqueries,
    SetOperations,
    SelectWithoutFrom,
    Having,
    Arithmetic,
    DivisionChecks,
    Temporal,
    Intervals,
    Ranges,
    Patterns,
    Opaque,
    UntypedStrings,
    UnknownAsText,
    IndependentListComparisons,
    WideIntegerLiterals,
    NumericWidening,
    ExtendedCasts,
    ImplicitLabels,
    ReservedColumnAliases,
    DescribeCasts,
    EraseExtremaModifier,
    PerGroupLimit,
    RowExpressions,
    ConditionalValues,
}

type TokenRepair = fn(&str, Vec<TokenWithSpan>) -> Result<Vec<TokenWithSpan>, FrontendError>;

#[derive(Clone, Copy)]
pub(super) struct Definition {
    pub(super) parser: &'static (dyn ParserDialect + Sync),
    pub(super) repair_tokens: TokenRepair,
    pub(super) identifiers: Identifiers,
    pub(super) reserved: &'static str,
    pub(super) hidden_columns: &'static [&'static str],
    pub(super) namespace: Namespace,
    pub(super) placeholders: Placeholders,
    pub(super) ascending_nulls: NullPlacement,
    pub(super) descending_nulls: NullPlacement,
    pub(super) extensions: &'static [Extension],
    pub(super) aggregate: fn(AggFunc) -> bool,
    pub(super) cast_type: fn(&DataType) -> bool,
    pub(super) max_scale_increase: Option<u16>,
    pub(super) numeric: fn(&str) -> Result<Numeric, NumericError>,
    pub(super) values: ValueRequirements,
    pub(super) support: &'static str,
}

impl Definition {
    pub(super) const fn standard(
        parser: &'static (dyn ParserDialect + Sync),
        values: ValueRequirements,
        support: &'static str,
    ) -> Self {
        Self {
            parser,
            repair_tokens: |_, tokens| Ok(tokens),
            identifiers: Identifiers::FoldAll,
            reserved: "",
            hidden_columns: &[],
            namespace: Namespace::SingleCatalog,
            placeholders: Placeholders::Anonymous,
            ascending_nulls: NullPlacement::Last,
            descending_nulls: NullPlacement::Last,
            extensions: &[],
            aggregate: |func| matches!(func, AggFunc::Count | AggFunc::Min | AggFunc::Max),
            cast_type: |_| false,
            max_scale_increase: None,
            numeric: plain_decimal,
            values,
            support,
        }
    }
}

fn plain_decimal(input: &str) -> Result<Numeric, NumericError> {
    Decimal::from_plain_str(input).map(Numeric::Finite).map_err(|error| match error {
        NumericParseError::InvalidSyntax => NumericError::InvalidSyntax { input: input.to_owned() },
        NumericParseError::Overflow => NumericError::Overflow,
    })
}

impl Dialect {
    pub(crate) const fn parser(self) -> &'static (dyn ParserDialect + Sync) {
        self.rules.parser
    }

    pub(crate) fn tokens(
        self,
        sql: &str,
        tokens: Vec<TokenWithSpan>,
    ) -> Result<Vec<TokenWithSpan>, FrontendError> {
        let mut tokens = (self.rules.repair_tokens)(sql, tokens)?;
        if matches!(self.rules.placeholders, Placeholders::Numbered) {
            return Ok(tokens);
        }
        let mut position = 0usize;
        for token in &mut tokens {
            let Token::Placeholder(value) = &mut token.token else { continue };
            if value != "?" {
                return Err(unsupported_at(
                    "expected an anonymous ? parameter",
                    from_sqlparser_span(sql, token.span),
                ));
            }
            position += 1;
            *value = format!("${position}");
        }
        Ok(tokens)
    }

    pub(crate) fn supports(self, extension: Extension) -> bool {
        self.rules.extensions.contains(&extension)
    }

    pub(crate) fn extended_strings(self) -> bool {
        self.supports(Extension::ExtendedStrings)
    }

    pub(crate) const fn namespace(self) -> Namespace {
        self.rules.namespace
    }

    pub(crate) const fn hidden_columns(self) -> &'static [&'static str] {
        self.rules.hidden_columns
    }

    /// Normalizes a name supplied by a schema or application without parsing SQL quotes.
    #[must_use]
    pub fn catalog_ident(self, text: &str) -> String {
        match self.rules.identifiers {
            Identifiers::PreserveQuoted { .. } => text.to_owned(),
            Identifiers::FoldAll => text.to_lowercase(),
        }
    }

    pub(crate) fn directive_ident(self, text: &str, quoted: bool) -> String {
        if quoted || matches!(self.rules.identifiers, Identifiers::FoldAll) {
            self.catalog_ident(text)
        } else {
            text.to_ascii_lowercase()
        }
    }

    pub(crate) fn normalize(self, ident: &Ident) -> String {
        let mut name = self.directive_ident(&ident.value, ident.quote_style.is_some());
        if let Identifiers::PreserveQuoted { max_bytes } = self.rules.identifiers {
            name.truncate(name.floor_char_boundary(max_bytes));
        }
        name
    }

    pub(crate) fn reserved(self, ident: &Ident) -> bool {
        ident.quote_style.is_none() && reserved_word(self.rules.reserved, &ident.value)
    }

    pub(crate) const fn default_nulls(self, direction: SortDirection) -> NullPlacement {
        match direction {
            SortDirection::Asc => self.rules.ascending_nulls,
            SortDirection::Desc => self.rules.descending_nulls,
        }
    }

    pub(crate) fn accepts_aggregate(self, func: AggFunc) -> bool {
        (self.rules.aggregate)(func)
    }

    pub(crate) fn accepts_cast_type(self, ty: &DataType) -> bool {
        (self.rules.cast_type)(ty)
    }

    pub(crate) fn integer_fits(self, value: i64) -> bool {
        match self.rules.values.integers {
            IntegerInputs::Unbounded => true,
            IntegerInputs::Bounded { min, max } => (min..=max).contains(&value),
        }
    }

    /// Text parses directly at the target precision. A numeric input can also
    /// require a scale increase that the engine cannot represent.
    pub(crate) fn represents_exactly(
        self,
        number: &Numeric,
        source_scale: Option<i16>,
        target: NumericTypmod,
    ) -> bool {
        if let (Some(source), Some(limit)) = (source_scale, self.rules.max_scale_increase)
            && target.scale() > source
            && target.scale().abs_diff(source) > limit
        {
            return false;
        }
        number.apply_typmod(target).as_ref() == Ok(number)
    }

    pub(crate) const fn max_decimal_precision(self) -> Option<u16> {
        match self.rules.values.numeric {
            NumericInputs::Unrestricted => None,
            NumericInputs::FiniteDecimal { max_precision } => Some(max_precision),
        }
    }

    pub(crate) fn accepts_fixed_decimal(self, value: &Numeric) -> bool {
        let Some(max_precision) = self.max_decimal_precision() else {
            return true;
        };
        let Numeric::Finite(decimal) = value else { return false };
        let Ok(scale) = i16::try_from(decimal.fractional_digits()) else { return false };
        let Ok(typmod) = NumericTypmod::new(max_precision, scale) else { return false };
        valid_decimal(typmod, max_precision) && decimal.apply_typmod(typmod).is_ok()
    }

    pub(crate) fn parse_numeric(self, input: &str) -> Result<Numeric, NumericError> {
        let number = (self.rules.numeric)(input)?;
        self.decimal_modifier(input)?;
        Ok(number)
    }

    pub(crate) fn decimal_modifier(
        self,
        input: &str,
    ) -> Result<Option<NumericTypmod>, NumericError> {
        let Some(max_precision) = self.max_decimal_precision() else {
            return Ok(None);
        };
        let plain = input.strip_prefix('-').unwrap_or(input);
        let (whole, frac) = plain.split_once('.').unwrap_or((plain, ""));
        let digits = whole.trim_start_matches('0').len() + frac.len();
        let precision = u16::try_from(digits.max(1)).map_err(|_| NumericError::Overflow)?;
        let scale = i16::try_from(frac.len()).map_err(|_| NumericError::Overflow)?;
        if precision > max_precision {
            return Err(NumericError::Overflow);
        }
        Ok(Some(NumericTypmod::new(precision, scale)?))
    }

    pub(crate) fn accepts_type(self, ty: SqlType) -> bool {
        match ty {
            SqlType::Date | SqlType::Timestamp | SqlType::TimestampTz => {
                self.supports(Extension::Temporal)
            }
            SqlType::Opaque => self.supports(Extension::Opaque),
            SqlType::Int | SqlType::Bool | SqlType::Text | SqlType::Numeric => true,
        }
    }

    pub(crate) fn validate_column(self, ty: ColumnType) -> Result<(), FrontendError> {
        if !self.accepts_type(ty.sql) {
            return Err(unsupported_at(format!("column type {} in {}", ty.sql, self.name), None));
        }
        if ty.sql == SqlType::Numeric
            && let Some(max_precision) = self.max_decimal_precision()
            && !ty.typmod.is_some_and(|m| valid_decimal(m, max_precision))
        {
            return Err(unsupported_at(
                format!("expected numeric(p,s) with 1 <= p <= {max_precision} and 0 <= s <= p"),
                None,
            ));
        }
        Ok(())
    }
}

pub(super) fn reserved_word(words: &str, value: &str) -> bool {
    words.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case(value))
}

// SQL: DECIMAL(p) has scale zero.
pub(crate) fn numeric_typmod(
    info: &ExactNumberInfo,
) -> Result<Option<NumericTypmod>, NumericError> {
    let (precision, scale) = match *info {
        ExactNumberInfo::None => return Ok(None),
        ExactNumberInfo::Precision(precision) => (precision, 0),
        ExactNumberInfo::PrecisionAndScale(precision, scale) => (precision, scale),
    };
    Ok(Some(NumericTypmod::from_raw(precision, scale)?))
}

pub(super) fn valid_decimal(modifier: NumericTypmod, max_precision: u16) -> bool {
    modifier.precision() <= max_precision
        && u16::try_from(modifier.scale()).is_ok_and(|s| s <= modifier.precision())
}
