use std::fmt;

use sqlws_ir::{ColumnName, ColumnType, SqlType};

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub enum OutputContract {
    Width(usize),
    Names(Vec<ColumnName>),
    Typed(Vec<(ColumnName, ColumnType)>),
}

impl OutputContract {
    pub const WIDTH_KEY: &'static str = "columns";
}

pub(crate) fn identifier(name: &ColumnName) -> String {
    name.sql_identifier().to_string()
}

pub(crate) fn type_name(ty: ColumnType) -> String {
    if let Some(modifier) = ty.typmod {
        return format!("numeric({}, {})", modifier.precision(), modifier.scale());
    }
    match ty.sql {
        SqlType::Int => "integer",
        SqlType::Bool => "boolean",
        SqlType::Numeric => "numeric",
        SqlType::Text => "text",
        SqlType::Date => "date",
        SqlType::Timestamp => "timestamp",
        SqlType::TimestampTz => "timestamptz",
        SqlType::Opaque => "opaque",
    }
    .to_owned()
}

impl fmt::Display for OutputContract {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fields: Vec<String> = match self {
            Self::Width(n) => return write!(f, "{} = {n}", Self::WIDTH_KEY),
            Self::Names(names) => names.iter().map(identifier).collect(),
            Self::Typed(fields) => fields
                .iter()
                .map(|(name, ty)| format!("{} {}", identifier(name), type_name(*ty)))
                .collect(),
        };
        f.write_str(&fields.join(", "))
    }
}
