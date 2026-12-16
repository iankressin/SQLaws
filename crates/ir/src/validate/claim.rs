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

    fn catalog() -> Catalog {
        let column = |name: &str, nullable| ColumnDef {
            name: ColumnName::new(name),
            ty: SqlType::Int.into(),
            nullable,
        };
        let orders = TableSchema { columns: vec![column("id", false), column("amount", true)] };
        Catalog { tables: BTreeMap::from([(TableName::public("orders"), orders)]) }
    }

    fn scan(name: &str, alias: Option<&str>) -> RelationalExpression {
        let table = TableName::public(name);
        RelationalExpression::Scan { table, alias: alias.map(RelationName::new) }
    }

    fn null_amount(says: Vec<Piece>) -> Probe {
        let amount = ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new("amount")));
        let predicate = ScalarExpression::unary(UnaryOp::IsNull, amount);
        let rows =
            RelationalExpression::Filter { input: Box::new(scan("orders", None)), predicate };
        Probe { rows, says: Message(says) }
    }

    fn value(name: &str) -> Piece {
        Piece::Value(ColumnName::new(name))
    }

    fn count(name: &str) -> Piece {
        Piece::Count(ColumnName::new(name))
    }

    #[test]
    fn validates_every_probe_and_every_piece_against_the_columns_it_returns() {
        let self_join = RelationalExpression::Join {
            kind: JoinKind::Inner,
            left: Box::new(scan("orders", Some("a"))),
            right: Box::new(scan("orders", Some("b"))),
            on: ScalarExpression::Literal(Literal::Bool(true)),
        };
        let returned =
            vec![Piece::Text(String::from("amount is NULL, id = ")), value("id"), count("amount")];
        let unknown_ghost =
            Err(IrError::UnknownColumn(ColumnRef::unqualified(ColumnName::new("ghost"))));
        let cases = [
            (vec![null_amount(returned)], Ok(())),
            (vec![], Err(IrError::ClaimWithoutProbes { claim: String::from("not_null(amount)") })),
            (
                vec![Probe { rows: scan("ghost", None), says: Message(Vec::new()) }],
                Err(IrError::UnknownTable(TableName::public("ghost").qualifier())),
            ),
            (vec![null_amount(vec![value("ghost")])], unknown_ghost.clone()),
            (vec![null_amount(vec![count("ghost")])], unknown_ghost.clone()),
            (
                vec![Probe { rows: self_join, says: Message(vec![value("id")]) }],
                Err(IrError::AmbiguousColumn(ColumnName::new("id"))),
            ),
            (vec![null_amount(Vec::new()), null_amount(vec![value("ghost")])], unknown_ghost),
        ];
        for (probes, expected) in cases {
            let label = ClaimLabel {
                law: LawName::new("not_null"),
                text: String::from("not_null(amount)"),
                part_of: None,
                on: None,
            };
            assert_eq!(validate_claim(&catalog(), &Claim { label, probes }), expected);
        }
    }
}
