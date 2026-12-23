use serde::{Deserialize, Serialize};

use crate::names::{ColumnName, LawName, TableName};
use crate::relational::RelationalExpression;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Claim {
    pub label: ClaimLabel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prerequisite: Option<Prerequisite>,
    pub probes: Vec<Probe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub errors: Option<StatementErrors>,
}

impl Claim {
    pub fn all_probes(&self) -> impl Iterator<Item = &Probe> {
        let unfinished = self.errors.iter().filter_map(|errors| errors.unfinished.as_ref());
        let checks = self.prerequisite.iter().chain(unfinished);
        checks.flat_map(|check| &check.probes).chain(&self.probes)
    }

    /// Every plan the claim reads.
    pub fn plans(&self) -> impl Iterator<Item = &RelationalExpression> {
        let raising = self.errors.iter().flat_map(|errors| &errors.rows);
        self.all_probes().map(|probe| &probe.rows).chain(raising)
    }
}

/// Inputs on which a statement stops with an error and returns no result to check.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct StatementErrors {
    /// Each row is one evaluation that raises. A counterexample leaves every plan empty.
    pub rows: Vec<RelationalExpression>,
    /// Errors that leave the law open even if every finished result meets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unfinished: Option<Prerequisite>,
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
