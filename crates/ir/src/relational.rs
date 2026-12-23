use serde::{Deserialize, Serialize};

use crate::aggregate::AggregateExpression;
use crate::expression::ScalarExpression;
use crate::law::VerificationBound;
use crate::names::{ColumnName, ColumnRef, RelationName, TableName};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum JoinKind {
    Inner,
    Left,
    Full,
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

// SQL: References to one materialized result must agree on which tied rows survive.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct LimitId(pub usize);

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct OrderedLimit {
    pub id: LimitId,
    // SQL: Rows with equal values here share one cutoff, NULLs included. Empty means one cutoff for all.
    pub partition: Vec<ScalarExpression>,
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
    // SQL: UNION ALL keeps every copy of every row of both inputs.
    UnionAll {
        left: Box<RelationalExpression>,
        right: Box<RelationalExpression>,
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
            Self::Join { left, right, .. } | Self::UnionAll { left, right } => vec![left, right],
        }
    }

    /// The scalar expressions this node evaluates itself, excluding those of its inputs.
    #[must_use]
    pub fn expressions(&self) -> Vec<&ScalarExpression> {
        match self {
            Self::Filter { predicate, .. } => vec![predicate],
            Self::Project { items, .. } => items.iter().map(|item| &item.expr).collect(),
            Self::Join { on, .. } => vec![on],
            Self::Limit { limit, .. } => {
                limit.partition.iter().chain(limit.keys.iter().map(|key| &key.expr)).collect()
            }
            Self::Scan { .. }
            | Self::UnionAll { .. }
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
                Self::Join { kind, left: map(left), right: map(right), on }
            }
            Self::UnionAll { left, right } => Self::UnionAll { left: map(left), right: map(right) },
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
        let descendants = self.inputs().into_iter().flat_map(Self::nodes);
        std::iter::once(self).chain(descendants).collect()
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
        self.nodes()
            .into_iter()
            .filter_map(|node| if let Self::Scan { table, .. } = node { Some(table) } else { None })
            .collect()
    }

    /// An upper bound on the rows this plan can emit, or `None` if no bound fits in `u64`.
    #[must_use]
    pub fn max_rows(&self) -> Option<u64> {
        u64::try_from(self.row_ceiling(u128::MAX)).ok()
    }

    /// Structural row capacity with at most `bound` rows per scan, saturated at `u128::MAX`.
    #[must_use]
    pub fn max_rows_at(&self, bound: VerificationBound) -> u128 {
        self.row_ceiling(bound.get() as u128)
    }

    fn row_ceiling(&self, scan: u128) -> u128 {
        match self {
            Self::Scan { .. } => scan,
            // SQL: A global aggregate emits exactly one row, even over empty input.
            Self::Aggregate { group_by, .. } if group_by.is_empty() => 1,
            Self::Filter { input, .. }
            | Self::Project { input, .. }
            | Self::Aggregate { input, .. }
            | Self::Distinct { input }
            | Self::Rename { input, .. } => input.row_ceiling(scan),
            Self::Limit { input, limit } => {
                let rows = input.row_ceiling(scan);
                // SQL: A cutoff per group keeps every row when each group fits within it.
                if limit.partition.is_empty() || limit.count == 0 {
                    rows.min(u128::from(limit.count))
                } else {
                    rows
                }
            }
            Self::UnionAll { left, right } => {
                left.row_ceiling(scan).saturating_add(right.row_ceiling(scan))
            }
            Self::Join { kind, left, right, .. } => {
                let rows = left.row_ceiling(scan);
                match kind {
                    JoinKind::Semi if right.row_ceiling(scan) == 0 => 0,
                    JoinKind::Semi | JoinKind::Anti => rows,
                    JoinKind::Inner => rows.saturating_mul(right.row_ceiling(scan)),
                    // SQL: A LEFT JOIN keeps each unmatched left row once, padded with NULLs.
                    JoinKind::Left => rows.saturating_mul(right.row_ceiling(scan).max(1)),
                    // SQL: A FULL JOIN also keeps each unmatched right row once.
                    JoinKind::Full => {
                        let other = right.row_ceiling(scan);
                        rows.saturating_mul(other).max(rows.saturating_add(other))
                    }
                }
            }
        }
    }
}
