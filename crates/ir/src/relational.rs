use serde::{Deserialize, Serialize};

use crate::expression::{AggregateExpression, ScalarExpression};
use crate::names::{ColumnName, ColumnRef, RelationName, TableName};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum JoinKind {
    Inner,
    Left,
    Semi,
    Anti,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ProjectionItem {
    pub expr: ScalarExpression,
    pub alias: ColumnName,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum SortDirection {
    Asc,
    Desc,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum NullPlacement {
    First,
    Last,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct OrderKey {
    pub expr: ScalarExpression,
    pub direction: SortDirection,
    pub nulls: NullPlacement,
}

// References to one materialized result must agree on which tied rows survive.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct LimitId(pub usize);

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct OrderedLimit {
    pub id: LimitId,
    pub count: u64,
    pub keys: Vec<OrderKey>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum RelationalExpression {
    Scan {
        table: TableName,
        alias: Option<RelationName>,
    },
    Filter {
        input: Box<RelationalExpression>,
        predicate: ScalarExpression,
    },
    Project {
        input: Box<RelationalExpression>,
        items: Vec<ProjectionItem>,
    },
    Join {
        kind: JoinKind,
        left: Box<RelationalExpression>,
        right: Box<RelationalExpression>,
        on: ScalarExpression,
    },
    Aggregate {
        input: Box<RelationalExpression>,
        group_by: Vec<ColumnRef>,
        aggregates: Vec<AggregateExpression>,
    },
    Distinct {
        input: Box<RelationalExpression>,
    },
    Limit {
        input: Box<RelationalExpression>,
        limit: OrderedLimit,
    },
    Rename {
        input: Box<RelationalExpression>,
        alias: RelationName,
    },
}
