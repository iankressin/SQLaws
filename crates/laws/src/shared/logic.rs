//! Two-valued predicates over SQL's three-valued comparisons.

use sqlws_ir::{BinaryOp, Literal, ScalarExpression, UnaryOp};

/// A condition that is never `NULL`: the only kind of condition a filter or a join takes.
///
/// A comparison such as [`eq`] is three-valued, so it reaches a
/// [`Relation`](crate::Relation) builder only through [`is_true`] or [`is_false`]:
///
/// ```
/// use sqlws_ir::{ColumnName, IrError};
/// use sqlws_laws::Relation;
/// use sqlws_laws::shared::logic::*;
///
/// fn keep_equal(relation: Relation<'_>) -> Result<Relation<'_>, IrError> {
///     let a = relation.col(&ColumnName::new("a"))?;
///     let b = relation.col(&ColumnName::new("b"))?;
///     relation.filter(is_true(eq(a, b)))
/// }
/// ```
///
/// A bare comparison does not compile:
///
/// ```compile_fail,E0308
/// use sqlws_ir::{ColumnName, IrError};
/// use sqlws_laws::Relation;
/// use sqlws_laws::shared::logic::*;
///
/// fn keep_equal(relation: Relation<'_>) -> Result<Relation<'_>, IrError> {
///     let a = relation.col(&ColumnName::new("a"))?;
///     let b = relation.col(&ColumnName::new("b"))?;
///     relation.filter(eq(a, b))
/// }
/// ```
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub struct TwoValued(ScalarExpression);

impl TwoValued {
    #[must_use]
    pub fn into_expression(self) -> ScalarExpression {
        self.0
    }
}

#[must_use]
pub fn same(a: ScalarExpression, b: ScalarExpression) -> TwoValued {
    // SQL 3-valued logic: `a = b` is UNKNOWN when either side is NULL, so equal values need two
    // non-NULL sides, and two NULLs are the same only through IS NULL.
    let both_present = all([is_not_null(a.clone()), is_not_null(b.clone())]);
    let equal = ScalarExpression::binary(BinaryOp::And, both_present.0, eq(a.clone(), b.clone()));
    let both_null = all([is_null(a), is_null(b)]);
    any([TwoValued(equal), both_null])
}

#[must_use]
pub fn is_true(p: ScalarExpression) -> TwoValued {
    // SQL 3-valued logic: FALSE AND UNKNOWN is FALSE, so the IS NOT NULL guard turns UNKNOWN into
    // FALSE.
    let known = ScalarExpression::unary(UnaryOp::IsNotNull, p.clone());
    TwoValued(ScalarExpression::binary(BinaryOp::And, known, p))
}

#[must_use]
pub fn is_false(p: ScalarExpression) -> TwoValued {
    let known = ScalarExpression::unary(UnaryOp::IsNotNull, p.clone());
    let negated = ScalarExpression::unary(UnaryOp::Not, p);
    TwoValued(ScalarExpression::binary(BinaryOp::And, known, negated))
}

#[must_use]
pub fn is_null(p: ScalarExpression) -> TwoValued {
    TwoValued(ScalarExpression::unary(UnaryOp::IsNull, p))
}

#[must_use]
pub fn is_not_null(p: ScalarExpression) -> TwoValued {
    TwoValued(ScalarExpression::unary(UnaryOp::IsNotNull, p))
}

#[must_use]
pub fn all(parts: impl IntoIterator<Item = TwoValued>) -> TwoValued {
    joined(BinaryOp::And, parts, always())
}

#[must_use]
pub fn any(parts: impl IntoIterator<Item = TwoValued>) -> TwoValued {
    joined(BinaryOp::Or, parts, TwoValued(boolean(false)))
}

#[must_use]
pub fn not(p: TwoValued) -> TwoValued {
    TwoValued(ScalarExpression::unary(UnaryOp::Not, p.0))
}

#[must_use]
pub fn always() -> TwoValued {
    TwoValued(boolean(true))
}

#[must_use]
pub fn eq(a: ScalarExpression, b: ScalarExpression) -> ScalarExpression {
    ScalarExpression::binary(BinaryOp::Eq, a, b)
}

#[must_use]
pub fn neq(a: ScalarExpression, b: ScalarExpression) -> ScalarExpression {
    ScalarExpression::binary(BinaryOp::Neq, a, b)
}

#[must_use]
pub fn lt(a: ScalarExpression, b: ScalarExpression) -> ScalarExpression {
    ScalarExpression::binary(BinaryOp::Lt, a, b)
}

#[must_use]
pub fn gt(a: ScalarExpression, b: ScalarExpression) -> ScalarExpression {
    ScalarExpression::binary(BinaryOp::Gt, a, b)
}

#[must_use]
pub fn int(value: i64) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Int(value))
}

fn joined(
    op: BinaryOp,
    parts: impl IntoIterator<Item = TwoValued>,
    of_nothing: TwoValued,
) -> TwoValued {
    parts
        .into_iter()
        .map(TwoValued::into_expression)
        .reduce(|left, right| ScalarExpression::binary(op, left, right))
        .map_or(of_nothing, TwoValued)
}

const fn boolean(value: bool) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Bool(value))
}

#[cfg(test)]
mod tests {
    use sqlws_ir::ColumnName;

    use super::*;
    use crate::testing::fixtures::{schema_catalog, table_relation};
    use crate::testing::plans::column;

    #[test]
    fn predicates_have_the_shapes_the_rules_name_and_still_validate() {
        let (a, b) = (|| column("a"), || column("b"));
        let cases: [(TwoValued, &str); 9] = [
            (
                same(a(), b()),
                "(((a IS NOT NULL) AND (b IS NOT NULL)) AND (a = b)) \
                 OR ((a IS NULL) AND (b IS NULL))",
            ),
            (is_true(eq(a(), b())), "((a = b) IS NOT NULL) AND (a = b)"),
            (is_false(lt(a(), b())), "((a < b) IS NOT NULL) AND (NOT (a < b))"),
            (is_true(neq(a(), int(1))), "((a != 1) IS NOT NULL) AND (a != 1)"),
            (is_true(gt(a(), int(1))), "((a > 1) IS NOT NULL) AND (a > 1)"),
            (is_not_null(a()), "a IS NOT NULL"),
            (not(is_null(a())), "NOT (a IS NULL)"),
            (all([is_null(a())]), "a IS NULL"),
            (any([is_null(a()), is_null(b()), always()]), "((a IS NULL) OR (b IS NULL)) OR TRUE"),
        ];
        let catalog = schema_catalog(&["t: a int, b int"]);
        let r = table_relation(&catalog, "t");
        let (ra, rb) =
            (r.col(&ColumnName::new("a")).unwrap(), r.col(&ColumnName::new("b")).unwrap());

        for (predicate, shape) in cases {
            assert_eq!(predicate.into_expression().to_string(), shape);
        }
        assert_eq!(all([]).into_expression(), ScalarExpression::Literal(Literal::Bool(true)));
        assert_eq!(any([]).into_expression(), ScalarExpression::Literal(Literal::Bool(false)));
        let kept = r.clone().filter(not(is_true(eq(ra, rb)))).unwrap();
        assert_eq!(kept.columns(), r.columns());
    }
}
