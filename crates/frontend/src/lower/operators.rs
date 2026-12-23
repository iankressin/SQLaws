use std::cmp::Ordering;
use std::fmt;

use sqlparser::ast::{BinaryOperator, Expr, UnaryOperator};
use sqlparser::tokenizer::Span;
use sqlws_ir::{BinaryOp, ScalarExpression, UnaryOp};

use crate::dialects::Extension;
use crate::error::FrontendError;

use super::Lowerer;
use super::rewrite::negated_if;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ComparisonOp {
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OperatorKind {
    Comparison(ComparisonOp),
    Arithmetic(BinaryOp),
    Logical(BinaryOp),
    Division(DivisionOp),
    Containment { element: Side },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DivisionOp {
    Quotient,
    Remainder,
}

impl fmt::Display for DivisionOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Quotient => "/",
            Self::Remainder => "%",
        })
    }
}

const BINARY_OPERATORS: [(BinaryOperator, OperatorKind); 14] = [
    (BinaryOperator::Eq, OperatorKind::Comparison(ComparisonOp::Eq)),
    (BinaryOperator::NotEq, OperatorKind::Comparison(ComparisonOp::Neq)),
    (BinaryOperator::Lt, OperatorKind::Comparison(ComparisonOp::Lt)),
    (BinaryOperator::LtEq, OperatorKind::Comparison(ComparisonOp::Lte)),
    (BinaryOperator::Gt, OperatorKind::Comparison(ComparisonOp::Gt)),
    (BinaryOperator::GtEq, OperatorKind::Comparison(ComparisonOp::Gte)),
    (BinaryOperator::And, OperatorKind::Logical(BinaryOp::And)),
    (BinaryOperator::Or, OperatorKind::Logical(BinaryOp::Or)),
    (BinaryOperator::Plus, OperatorKind::Arithmetic(BinaryOp::Add)),
    (BinaryOperator::Minus, OperatorKind::Arithmetic(BinaryOp::Sub)),
    (BinaryOperator::Divide, OperatorKind::Division(DivisionOp::Quotient)),
    (BinaryOperator::Modulo, OperatorKind::Division(DivisionOp::Remainder)),
    (BinaryOperator::ArrowAt, OperatorKind::Containment { element: Side::Left }),
    (BinaryOperator::AtArrow, OperatorKind::Containment { element: Side::Right }),
];

const UNARY_OPERATORS: [(UnaryOperator, UnaryOp); 2] =
    [(UnaryOperator::Not, UnaryOp::Not), (UnaryOperator::Minus, UnaryOp::Neg)];

impl OperatorKind {
    pub(super) fn available(self, dialect: crate::Dialect) -> bool {
        match self {
            Self::Arithmetic(_) => dialect.supports(Extension::Arithmetic),
            Self::Division(_) => dialect.supports(Extension::DivisionChecks),
            Self::Containment { .. } => dialect.supports(Extension::Ranges),
            Self::Logical(_) | Self::Comparison(_) => true,
        }
    }
}

pub(crate) fn is_bare_comparison(expr: &Expr) -> bool {
    let Expr::BinaryOp { op, .. } = expr else { return false };
    matches!(binary_operator(op), Some(OperatorKind::Comparison(_)))
}

pub(super) fn binary_operator(op: &BinaryOperator) -> Option<OperatorKind> {
    BINARY_OPERATORS.iter().find(|(sql, _)| sql == op).map(|(_, kind)| *kind)
}

pub(super) fn unary_operator(op: UnaryOperator) -> Option<UnaryOp> {
    UNARY_OPERATORS.iter().find(|(sql, _)| *sql == op).map(|(_, unary)| *unary)
}

impl Lowerer<'_> {
    pub(super) fn unsupported_operator(&self, op: &BinaryOperator, span: Span) -> FrontendError {
        self.unsupported(format!("binary operator `{op}`"), span)
    }
}

impl ComparisonOp {
    pub(super) const fn binary_op(self) -> BinaryOp {
        match self {
            Self::Eq => BinaryOp::Eq,
            Self::Neq => BinaryOp::Neq,
            Self::Lt => BinaryOp::Lt,
            Self::Lte => BinaryOp::Lte,
            Self::Gt => BinaryOp::Gt,
            Self::Gte => BinaryOp::Gte,
        }
    }

    pub(super) const fn flipped(self) -> Self {
        match self {
            Self::Eq => Self::Eq,
            Self::Neq => Self::Neq,
            Self::Lt => Self::Gt,
            Self::Lte => Self::Gte,
            Self::Gt => Self::Lt,
            Self::Gte => Self::Lte,
        }
    }

    pub(super) fn apply(self, left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
        ScalarExpression::binary(self.binary_op(), left, right)
    }

    pub(super) fn text_comparison(
        self,
        left: ScalarExpression,
        right: ScalarExpression,
    ) -> ScalarExpression {
        let (a, b, negate) = match self {
            Self::Lt => (left, right, false),
            Self::Gt => (right, left, false),
            Self::Gte => (left, right, true),
            Self::Lte => (right, left, true),
            Self::Eq | Self::Neq => return self.apply(left, right),
        };
        negated_if(negate, ScalarExpression::binary(BinaryOp::TextBefore, a, b))
    }

    pub(super) const fn holds(self, ordering: Ordering) -> bool {
        match self {
            Self::Eq => ordering.is_eq(),
            Self::Neq => ordering.is_ne(),
            Self::Lt => ordering.is_lt(),
            Self::Lte => ordering.is_le(),
            Self::Gt => ordering.is_gt(),
            Self::Gte => ordering.is_ge(),
        }
    }
}
