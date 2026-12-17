use serde::{Deserialize, Serialize};

use crate::names::{ColumnName, LawName, TableName};
use crate::relational::RelationalExpression;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Claim {
    pub label: ClaimLabel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prerequisite: Option<Prerequisite>,
    pub probes: Vec<Probe>,
}

impl Claim {
    pub fn all_probes(&self) -> impl Iterator<Item = &Probe> {
        self.prerequisite.iter().flat_map(|check| &check.probes).chain(&self.probes)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Prerequisite {
    pub reason: String,
    pub probes: Vec<Probe>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ClaimLabel {
    pub law: LawName,
    pub text: String,
    pub part_of: Option<String>,
    pub on: Option<TableName>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Probe {
    pub rows: RelationalExpression,
    pub says: Message,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Message(pub Vec<Piece>);

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Piece {
    Text(String),
    Value(ColumnName),
    Count(ColumnName),
}
