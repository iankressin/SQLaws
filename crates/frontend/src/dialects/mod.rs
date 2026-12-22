//! Schema-selected SQL semantics. The IR's SQL dialect is only a printer.

mod shared;

use std::fmt;

use serde::{Deserialize, Deserializer, de};

use crate::lower::unsupported_at;
use shared::Definition;
pub(crate) use shared::{Extension, Namespace, numeric_typmod};

/// Input bounds for both table cells and symbolic parameters.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ValueRequirements {
    pub integers: IntegerInputs,
    pub numeric: NumericInputs,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum IntegerInputs {
    #[default]
    Unbounded,
    Bounded {
        min: i64,
        max: i64,
    },
}

/// A finite domain requires a checked precision and scale on every stored decimal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum NumericInputs {
    #[default]
    Unrestricted,
    FiniteDecimal {
        max_precision: u16,
    },
}

/// An immutable handle to a registered SQL dialect.
#[derive(Clone, Copy)]
pub struct Dialect {
    name: &'static str,
    rules: &'static Definition,
}

macro_rules! register_dialects {
    ($default:ident $(, $other:ident)* $(,)?) => {
        mod $default;
        $(mod $other;)*

        const DEFAULT: Dialect = Dialect {
            name: stringify!($default),
            rules: &$default::DEFINITION,
        };
        const REGISTRY: &[Dialect] = &[
            DEFAULT,
            $(Dialect { name: stringify!($other), rules: &$other::DEFINITION },)*
        ];
        const NAMES: &[&str] = &[stringify!($default), $(stringify!($other),)*];
    };
}

register_dialects!(postgres, presto);

#[cfg(test)]
pub(crate) const EXAMPLE: Dialect = Dialect {
    name: "example",
    rules: &Definition { descending_nulls: sqlws_ir::NullPlacement::Last, ..*DEFAULT.rules },
};

#[cfg(test)]
pub(crate) const BOUNDED: Dialect = Dialect {
    name: "bounded",
    rules: &Definition {
        reserved: "table",
        max_scale_increase: Some(4),
        cast_type: |ty| matches!(ty, sqlparser::ast::DataType::Decimal(_)),
        ..Definition::standard(
            &sqlparser::dialect::GenericDialect {},
            ValueRequirements {
                integers: IntegerInputs::Bounded { min: -128, max: 127 },
                numeric: NumericInputs::FiniteDecimal { max_precision: 5 },
            },
            "",
        )
    },
};

impl Dialect {
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.name
    }

    #[must_use]
    pub const fn registered() -> &'static [Self] {
        REGISTRY
    }

    #[must_use]
    pub const fn value_requirements(self) -> ValueRequirements {
        self.rules.values
    }

    pub(crate) const fn support(self) -> &'static str {
        self.rules.support
    }
}

impl Default for Dialect {
    fn default() -> Self {
        DEFAULT
    }
}

impl fmt::Debug for Dialect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Dialect").field(&self.name).finish()
    }
}

impl PartialEq for Dialect {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for Dialect {}

impl<'de> Deserialize<'de> for Dialect {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        REGISTRY
            .iter()
            .copied()
            .find(|dialect| dialect.name == name)
            .ok_or_else(|| de::Error::unknown_variant(&name, NAMES))
    }
}
