use serde::{Deserialize, Serialize};

use crate::aggregate::AggregateExpression;
use crate::expression::ScalarExpression;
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

impl RelationalExpression {
    /// The child plans this node reads, left to right.
    #[must_use]
    pub fn inputs(&self) -> Vec<&Self> {
        match self {
            Self::Scan { .. } => Vec::new(),
            Self::Filter { input, .. }
            | Self::Project { input, .. }
            | Self::Aggregate { input, .. }
            | Self::Distinct { input }
            | Self::Limit { input, .. }
            | Self::Rename { input, .. } => vec![input],
            Self::Join { left, right, .. } => vec![left, right],
        }
    }

    /// The scalar expressions this node evaluates itself, excluding those of its inputs.
    #[must_use]
    pub fn expressions(&self) -> Vec<&ScalarExpression> {
        match self {
            Self::Filter { predicate, .. } => vec![predicate],
            Self::Project { items, .. } => items.iter().map(|item| &item.expr).collect(),
            Self::Join { on, .. } => vec![on],
            Self::Limit { limit, .. } => limit.keys.iter().map(|key| &key.expr).collect(),
            Self::Scan { .. }
            | Self::Aggregate { .. }
            | Self::Distinct { .. }
            | Self::Rename { .. } => Vec::new(),
        }
    }

    /// Rebuilds this node with every child plan replaced by `f(child)`.
    #[must_use]
    pub fn map_inputs(self, mut f: impl FnMut(Self) -> Self) -> Self {
        let mut map = |input: Box<Self>| Box::new(f(*input));
        match self {
            Self::Scan { .. } => self,
            Self::Filter { input, predicate } => Self::Filter { input: map(input), predicate },
            Self::Project { input, items } => Self::Project { input: map(input), items },
            Self::Join { kind, left, right, on } => {
                let left = map(left);
                Self::Join { kind, left, right: map(right), on }
            }
            Self::Aggregate { input, group_by, aggregates } => {
                Self::Aggregate { input: map(input), group_by, aggregates }
            }
            Self::Distinct { input } => Self::Distinct { input: map(input) },
            Self::Limit { input, limit } => Self::Limit { input: map(input), limit },
            Self::Rename { input, alias } => Self::Rename { input: map(input), alias },
        }
    }

    /// This node and every node below it, in pre-order.
    #[must_use]
    pub fn nodes(&self) -> Vec<&Self> {
        let mut nodes = vec![self];
        for input in self.inputs() {
            nodes.extend(input.nodes());
        }
        nodes
    }

    /// Every scalar expression node evaluated anywhere in the plan.
    #[must_use]
    pub fn scalar_nodes(&self) -> Vec<&ScalarExpression> {
        self.nodes()
            .into_iter()
            .flat_map(Self::expressions)
            .flat_map(ScalarExpression::nodes)
            .collect()
    }

    /// The base table of every `Scan` in the plan, with repeats.
    #[must_use]
    pub fn scanned_tables(&self) -> Vec<&TableName> {
        self.nodes().into_iter().filter_map(Self::scanned_table).collect()
    }

    const fn scanned_table(&self) -> Option<&TableName> {
        match self {
            Self::Scan { table, .. } => Some(table),
            Self::Filter { .. }
            | Self::Project { .. }
            | Self::Join { .. }
            | Self::Aggregate { .. }
            | Self::Distinct { .. }
            | Self::Limit { .. }
            | Self::Rename { .. } => None,
        }
    }

    /// An upper bound on the rows this plan can emit, or `None` when it depends on input size.
    #[must_use]
    pub fn max_rows(&self) -> Option<u64> {
        match self {
            Self::Scan { .. } => None,
            // A global aggregate emits exactly one row, even over empty input.
            Self::Aggregate { group_by, .. } if group_by.is_empty() => Some(1),
            Self::Filter { input, .. }
            | Self::Project { input, .. }
            | Self::Aggregate { input, .. }
            | Self::Distinct { input }
            | Self::Rename { input, .. } => input.max_rows(),
            Self::Limit { input, limit } => {
                Some(input.max_rows().map_or(limit.count, |rows| rows.min(limit.count)))
            }
            // A LEFT JOIN keeps each unmatched left row once, padded with NULLs.
            Self::Join { kind, left, right, .. } => match kind {
                JoinKind::Semi | JoinKind::Anti => left.max_rows(),
                JoinKind::Inner => left.max_rows()?.checked_mul(right.max_rows()?),
                JoinKind::Left => left.max_rows()?.checked_mul(right.max_rows()?.max(1)),
            },
        }
    }
}
