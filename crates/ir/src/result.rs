use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use serde::{Deserialize, Deserializer, Serialize};

use crate::claim::ClaimLabel;
use crate::expression::Literal;
use crate::law::VerificationBound;
use crate::names::{ColumnName, TableName};
use crate::numeric::Numeric;
use crate::schema::{OutputSchema, SqlType};
use crate::temporal::{Date, Timestamp};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum CellValue {
    Null,
    Int(i128),
    Bool(bool),
    Text(String),
    Date(Date),
    Timestamp(Timestamp),
    TimestampTz(#[serde(with = "crate::temporal::utc_text")] Timestamp),
    Numeric(Numeric),
    Opaque(String),
}

impl From<&Literal> for CellValue {
    fn from(literal: &Literal) -> Self {
        match literal {
            Literal::Null | Literal::TypedNull(_) => Self::Null,
            Literal::Int(value) => Self::Int(i128::from(*value)),
            Literal::Bool(value) => Self::Bool(*value),
            Literal::Text(text) => Self::Text(text.clone()),
            Literal::Date(date) => Self::Date(*date),
            Literal::Timestamp(at) => Self::Timestamp(*at),
            Literal::TimestampTz(at) => Self::TimestampTz(*at),
            Literal::Numeric(number) => Self::Numeric(number.clone()),
        }
    }
}

impl CellValue {
    #[must_use]
    pub const fn is_null(&self) -> bool {
        self.sql_type().is_none()
    }

    #[must_use]
    pub const fn sql_type(&self) -> Option<SqlType> {
        match self {
            Self::Null => None,
            Self::Int(_) => Some(SqlType::Int),
            Self::Bool(_) => Some(SqlType::Bool),
            Self::Text(_) => Some(SqlType::Text),
            Self::Date(_) => Some(SqlType::Date),
            Self::Timestamp(_) => Some(SqlType::Timestamp),
            Self::TimestampTz(_) => Some(SqlType::TimestampTz),
            Self::Numeric(_) => Some(SqlType::Numeric),
            Self::Opaque(_) => Some(SqlType::Opaque),
        }
    }

    #[must_use]
    pub fn matches_type(&self, expected: SqlType) -> bool {
        self.sql_type().is_none_or(|actual| actual == expected)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Row {
    pub cells: Vec<CellValue>,
}

// SQL: tables use bag (multiset) semantics: identical rows are distinct unless DISTINCT is present.
#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct TableInstance {
    pub columns: Vec<ColumnName>,
    pub rows: Vec<Row>,
}

impl TableInstance {
    #[must_use]
    pub fn column_index(&self, name: &ColumnName) -> Option<usize> {
        self.columns.iter().position(|column| column == name)
    }
}

pub type ParameterValues = BTreeMap<NonZeroUsize, CellValue>;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Counterexample {
    pub inputs: BTreeMap<TableName, TableInstance>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: ParameterValues,
    pub output: TableInstance,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperandEvidence {
    pub inputs: BTreeMap<TableName, TableInstance>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: ParameterValues,
    pub operands: TableInstance,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ClaimResult {
    pub label: ClaimLabel,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Outcome {
    Proven { bound: VerificationBound, uses: Vec<ClaimLabel> },
    Violated { counterexample: Counterexample, witness: Witness },
    Inconclusive { reason: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ReportOutcome {
    Proven { bound: VerificationBound, uses: Vec<ClaimLabel> },
    Violated(ReportViolation),
    Inconclusive { reason: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReportViolation {
    Schema { schema: OutputSchema },
    Operands { key: String, data: OperandEvidence, witness: Witness },
    Rows { counterexample: Counterexample, witness: Witness },
}

impl ReportViolation {
    #[must_use]
    pub fn valid_operand_key(key: &str) -> bool {
        !matches!(key, "" | "schema" | "counterexample" | "witness")
    }
}

impl Serialize for ReportViolation {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;

        let mut fields = serializer.serialize_map(None)?;
        match self {
            Self::Schema { schema } => fields.serialize_entry("schema", schema)?,
            Self::Operands { key, data, witness } => {
                if !Self::valid_operand_key(key) {
                    return Err(serde::ser::Error::custom("invalid operand evidence key"));
                }
                fields.serialize_entry(key, data)?;
                fields.serialize_entry("witness", witness)?;
            }
            Self::Rows { counterexample, witness } => {
                fields.serialize_entry("counterexample", counterexample)?;
                fields.serialize_entry("witness", witness)?;
            }
        }
        fields.end()
    }
}

impl<'de> Deserialize<'de> for ReportViolation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(ViolationVisitor)
    }
}

struct ViolationVisitor;

impl<'de> serde::de::Visitor<'de> for ViolationVisitor {
    type Value = ReportViolation;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a schema or one evidence table with a witness")
    }

    fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        use serde::de::Error;

        let (mut schema, mut rows, mut operands, mut witness) = (None, None, None, None);
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "schema" if schema.is_none() => schema = Some(map.next_value()?),
                "counterexample" if rows.is_none() => rows = Some(map.next_value()?),
                "witness" if witness.is_none() => witness = Some(map.next_value()?),
                _ if !ReportViolation::valid_operand_key(&key) => {
                    return Err(M::Error::custom("invalid evidence key"));
                }
                _ if operands.is_none() => operands = Some((key, map.next_value()?)),
                _ => return Err(M::Error::custom("repeated operand evidence")),
            }
        }
        match (schema, rows, operands, witness) {
            (Some(schema), None, None, None) => Ok(ReportViolation::Schema { schema }),
            (None, Some(counterexample), None, Some(witness)) => {
                Ok(ReportViolation::Rows { counterexample, witness })
            }
            (None, None, Some((key, data)), Some(witness)) => {
                Ok(ReportViolation::Operands { key, data, witness })
            }
            _ => Err(M::Error::custom("mismatched evidence and witness")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Witness {
    pub probe: usize,
    pub row: Row,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn cell_value_is_null_sql_type_and_matches_type_cover_all_variants() {
        let cases = [
            (CellValue::Null, true, None),
            (CellValue::Int(42), false, Some(SqlType::Int)),
            (CellValue::Bool(true), false, Some(SqlType::Bool)),
            (CellValue::Text(String::from("ok")), false, Some(SqlType::Text)),
            (CellValue::Date(Date::INFINITY), false, Some(SqlType::Date)),
            (CellValue::Date(Date::MIN), false, Some(SqlType::Date)),
            (CellValue::Timestamp(Timestamp::MIN), false, Some(SqlType::Timestamp)),
            (CellValue::TimestampTz(Timestamp::MAX), false, Some(SqlType::TimestampTz)),
            (CellValue::TimestampTz(Timestamp::MIN), false, Some(SqlType::TimestampTz)),
            (CellValue::Numeric(Numeric::NaN), false, Some(SqlType::Numeric)),
            (CellValue::Numeric(Numeric::Infinity), false, Some(SqlType::Numeric)),
            (CellValue::Opaque(String::from("v0")), false, Some(SqlType::Opaque)),
        ];
        let all_types: BTreeSet<SqlType> = cases.iter().filter_map(|(_, _, ty)| *ty).collect();
        assert_eq!(all_types.len(), 8, "the cases cover every SqlType");
        for (value, is_null, ty) in cases {
            assert_eq!(value.is_null(), is_null);
            assert_eq!(value.sql_type(), ty);
            for &candidate in &all_types {
                let expected = ty.is_none_or(|own| own == candidate);
                assert_eq!(value.matches_type(candidate), expected, "{value:?} as {candidate:?}");
            }
        }
    }

    #[test]
    fn table_instance_column_index_resolves_positional_columns() {
        let table = TableInstance {
            columns: vec![ColumnName::new("id"), ColumnName::new("amount")],
            rows: vec![Row { cells: vec![CellValue::Int(1), CellValue::Null] }],
        };
        let index = |name| table.column_index(&ColumnName::new(name));
        assert_eq!([index("id"), index("amount"), index("missing")], [Some(0), Some(1), None]);
        assert_eq!(table.rows[0].cells[1], CellValue::Null);
    }
}
