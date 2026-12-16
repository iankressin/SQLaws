use crate::claim::{Claim, Piece, Probe};
use crate::error::IrError;
use crate::schema::{Catalog, OutputSchema};

use super::plan::validate_plan;

/// # Errors
/// Returns [`IrError::ClaimWithoutProbes`] if `claim` has no probes, the error of
/// [`validate_plan`] for the first probe whose rows fail validation, or [`IrError::UnknownColumn`]
/// or [`IrError::AmbiguousColumn`] for the first message piece that names no single column the
/// probe returns.
pub fn validate_claim(catalog: &Catalog, claim: &Claim) -> Result<(), IrError> {
    if claim.probes.is_empty() {
        return Err(IrError::ClaimWithoutProbes { claim: claim.label.text.clone() });
    }
    claim.probes.iter().try_for_each(|probe| validate_probe(catalog, probe))
}

fn validate_probe(catalog: &Catalog, probe: &Probe) -> Result<(), IrError> {
    let schema = validate_plan(catalog, &probe.rows)?;
    probe.says.0.iter().try_for_each(|piece| validate_piece(&schema, piece))
}

fn validate_piece(schema: &OutputSchema, piece: &Piece) -> Result<(), IrError> {
    match piece {
        Piece::Text(_) => Ok(()),
        Piece::Value(column) | Piece::Count(column) => {
            schema.resolve_unqualified(column).map(|_| ())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::validate_claim;
    use crate::claim::{Claim, ClaimLabel, Message, Piece, Probe};
    use crate::error::IrError;
    use crate::expression::{Literal, ScalarExpression, UnaryOp};
    use crate::names::{ColumnName, ColumnRef, LawName, RelationName, TableName};
    use crate::relational::{JoinKind, RelationalExpression};
    use crate::schema::{Catalog, ColumnDef, SqlType, TableSchema};

    fn column_def(name: &str, nullable: bool) -> ColumnDef {
        ColumnDef { name: ColumnName::new(name), ty: SqlType::Int.into(), nullable }
    }

    fn catalog() -> Catalog {
        let orders =
            TableSchema { columns: vec![column_def("id", false), column_def("amount", true)] };
        Catalog { tables: BTreeMap::from([(TableName::public("orders"), orders)]) }
    }

    fn scan(name: &str, alias: Option<&str>) -> RelationalExpression {
        RelationalExpression::Scan {
            table: TableName::public(name),
            alias: alias.map(RelationName::new),
        }
    }

    fn null_amount(says: Vec<Piece>) -> Probe {
        let amount = ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new("amount")));
        let rows = RelationalExpression::Filter {
            input: Box::new(scan("orders", None)),
            predicate: ScalarExpression::Unary { op: UnaryOp::IsNull, expr: Box::new(amount) },
        };
        Probe { rows, says: Message(says) }
    }

    fn claim(probes: Vec<Probe>) -> Claim {
        let label = ClaimLabel {
            law: LawName::new("not_null"),
            text: String::from("not_null(amount)"),
            part_of: None,
            on: None,
        };
        Claim { label, probes }
    }

    fn value(name: &str) -> Piece {
        Piece::Value(ColumnName::new(name))
    }

    fn unknown_ghost() -> Result<(), IrError> {
        Err(IrError::UnknownColumn(ColumnRef::unqualified(ColumnName::new("ghost"))))
    }

    #[test]
    fn accepts_a_probe_whose_pieces_name_returned_columns() {
        let says = vec![
            Piece::Text(String::from("amount is NULL, id = ")),
            value("id"),
            Piece::Count(ColumnName::new("amount")),
        ];
        assert_eq!(validate_claim(&catalog(), &claim(vec![null_amount(says)])), Ok(()));
    }

    #[test]
    fn rejects_a_claim_without_probes() {
        assert_eq!(
            validate_claim(&catalog(), &claim(Vec::new())),
            Err(IrError::ClaimWithoutProbes { claim: String::from("not_null(amount)") })
        );
    }

    #[test]
    fn rejects_a_probe_that_fails_plan_validation() {
        let ghost = Probe { rows: scan("ghost", None), says: Message(Vec::new()) };
        assert_eq!(
            validate_claim(&catalog(), &claim(vec![ghost])),
            Err(IrError::UnknownTable(TableName::public("ghost").qualifier()))
        );
    }

    #[test]
    fn rejects_a_piece_that_names_a_missing_or_ambiguous_column() {
        let missing_value = null_amount(vec![value("ghost")]);
        let missing_count = null_amount(vec![Piece::Count(ColumnName::new("ghost"))]);
        assert_eq!(validate_claim(&catalog(), &claim(vec![missing_value])), unknown_ghost());
        assert_eq!(validate_claim(&catalog(), &claim(vec![missing_count])), unknown_ghost());

        let self_join = RelationalExpression::Join {
            kind: JoinKind::Inner,
            left: Box::new(scan("orders", Some("a"))),
            right: Box::new(scan("orders", Some("b"))),
            on: ScalarExpression::Literal(Literal::Bool(true)),
        };
        let ambiguous = Probe { rows: self_join, says: Message(vec![value("id")]) };
        assert_eq!(
            validate_claim(&catalog(), &claim(vec![ambiguous])),
            Err(IrError::AmbiguousColumn(ColumnName::new("id")))
        );
    }

    #[test]
    fn checks_every_probe_not_only_the_first() {
        let probes = vec![null_amount(Vec::new()), null_amount(vec![value("ghost")])];
        assert_eq!(validate_claim(&catalog(), &claim(probes)), unknown_ghost());
    }
}
