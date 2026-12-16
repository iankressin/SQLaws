use std::error::Error;
use std::fmt;

use sqlws_ir::{
    Catalog, CellValue, Claim, ColumnName, IrError, OutputColumn, Piece, Row, Witness,
    validate_plan,
};

use crate::render::format_cell;

#[derive(Debug, Clone, Eq, PartialEq)]
pub(crate) enum ViolationError {
    MissingProbe { probe: usize },
    MissingCell { column: ColumnName },
    Ir(IrError),
}

impl fmt::Display for ViolationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingProbe { probe } => {
                write!(f, "the witness names probe {probe}, which the claim lacks")
            }
            Self::MissingCell { column } => write!(f, "the witness row has no cell for `{column}`"),
            Self::Ir(source) => fmt::Display::fmt(source, f),
        }
    }
}

impl Error for ViolationError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::MissingProbe { .. } | Self::MissingCell { .. } => None,
            Self::Ir(source) => source.source(),
        }
    }
}

impl From<IrError> for ViolationError {
    fn from(source: IrError) -> Self {
        Self::Ir(source)
    }
}

pub(crate) fn violation(
    catalog: &Catalog,
    claim: &Claim,
    witness: &Witness,
) -> Result<String, ViolationError> {
    let Some(probe) = claim.probes.get(witness.probe) else {
        return Err(ViolationError::MissingProbe { probe: witness.probe });
    };
    let columns = validate_plan(catalog, &probe.rows)?.columns;
    probe.says.0.iter().map(|piece| piece_text(piece, &columns, &witness.row)).collect()
}

fn piece_text(
    piece: &Piece,
    columns: &[OutputColumn],
    row: &Row,
) -> Result<String, ViolationError> {
    match piece {
        Piece::Text(text) => Ok(text.clone()),
        Piece::Value(column) | Piece::Count(column) => {
            witness_cell(columns, row, column).map(sentence_cell)
        }
    }
}

fn witness_cell<'r>(
    columns: &[OutputColumn],
    row: &'r Row,
    name: &ColumnName,
) -> Result<&'r CellValue, ViolationError> {
    columns
        .iter()
        .position(|column| column.name == *name)
        .and_then(|index| row.cells.get(index))
        .ok_or_else(|| ViolationError::MissingCell { column: name.clone() })
}

fn sentence_cell(value: &CellValue) -> String {
    // SQL SUM over zero non-NULL rows returns NULL, so a total in the sentence can be the SQL NULL.
    if value.is_null() { String::from("NULL") } else { format_cell(value) }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use sqlws_ir::{
        AggOp, AggregateExpression, Catalog, CellValue, Claim, ClaimLabel, ColumnDef, ColumnName,
        ColumnRef, IrError, LawName, Message, Piece, Probe, ProjectionItem, RelationalExpression,
        Row, ScalarExpression, SqlType, TableName, TableSchema, Witness,
    };

    use super::{ViolationError, violation};

    const SCHEMA: &str = r#"
[[tables]]
name = "t"
columns = [
  { name = "a", type = "int", nullable = true },
  { name = "b", type = "text", nullable = true },
]
"#;

    fn law_claims(sql: &str) -> (Catalog, Vec<Claim>) {
        let schema = sqlws_frontend::parse_schema_toml(SCHEMA).expect("schema should parse");
        let prepared =
            sqlws_frontend::prepare_query(sql, &schema, None).expect("query should prepare");
        (prepared.spec.catalog, prepared.spec.laws)
    }

    fn witness(probe: usize, cells: Vec<CellValue>) -> Witness {
        Witness { probe, row: Row { cells } }
    }

    fn text(value: &str) -> CellValue {
        CellValue::Text(String::from(value))
    }

    fn column(name: &str) -> ColumnName {
        ColumnName::new(name)
    }

    fn table_t() -> Catalog {
        let a =
            ColumnDef { name: column("a"), ty: SqlType::Int, nullable: true, numeric_typmod: None };
        Catalog {
            tables: BTreeMap::from([(TableName::public("t"), TableSchema { columns: vec![a] })]),
        }
    }

    fn scan(table: &str) -> RelationalExpression {
        RelationalExpression::Scan { table: TableName::public(table), alias: None }
    }

    fn reference(name: &str) -> ScalarExpression {
        ScalarExpression::Column(ColumnRef::unqualified(column(name)))
    }

    fn copies_then_a() -> RelationalExpression {
        let groups = RelationalExpression::Aggregate {
            input: Box::new(scan("t")),
            group_by: vec![ColumnRef::unqualified(column("a"))],
            aggregates: vec![AggregateExpression {
                op: AggOp::count_star(),
                alias: column("copies"),
            }],
        };
        let items = ["copies", "a"]
            .map(|name| ProjectionItem { expr: reference(name), alias: column(name) })
            .to_vec();
        RelationalExpression::Project { input: Box::new(groups), items }
    }

    fn duplicate_a_claim(rows: RelationalExpression, value_column: &str) -> Claim {
        let says = Message(vec![
            Piece::Text(String::from("a = ")),
            Piece::Value(column(value_column)),
            Piece::Text(String::from(": ")),
            Piece::Count(column("copies")),
            Piece::Text(String::from(" rows")),
        ]);
        let label = ClaimLabel {
            law: LawName::new("unique"),
            text: String::from("unique(a)"),
            part_of: None,
            on: None,
        };
        Claim { label, probes: vec![Probe { rows, says }] }
    }

    #[test]
    fn violation_fills_each_piece() {
        let (catalog, claims) = law_claims(
            "-- @law unique(a)\n-- @law not_null(a)\n-- @law unique(b)\nSELECT a, b FROM t",
        );
        let [unique_a, not_null_a, unique_b] = claims.as_slice() else {
            panic!("expected three law claims, got: {claims:?}");
        };
        let null_key = witness(0, vec![CellValue::Null, CellValue::Int(2)]);
        assert_eq!(violation(&catalog, unique_a, &null_key).unwrap(), "a = NULL: 2 rows");
        let null_cell = witness(0, vec![CellValue::Null, text("x")]);
        assert_eq!(violation(&catalog, not_null_a, &null_cell).unwrap(), "a is NULL");
        let text_key = witness(0, vec![text("x"), CellValue::Int(3)]);
        assert_eq!(violation(&catalog, unique_b, &text_key).unwrap(), "b = \"x\": 3 rows");

        let (catalog, claims) =
            law_claims("-- @law preserves_sum(t.a -> total)\nSELECT SUM(a) AS total FROM t");
        let [preserves_sum] = claims.as_slice() else {
            panic!("expected one law claim, got: {claims:?}");
        };
        let null_input = witness(0, vec![CellValue::Null, CellValue::Int(5)]);
        assert_eq!(
            violation(&catalog, preserves_sum, &null_input).unwrap(),
            "SUM(total) = 5, SUM(public.t.a) = NULL"
        );
    }

    #[test]
    fn violation_reads_cells_by_probe_column() {
        let claim = duplicate_a_claim(copies_then_a(), "a");
        let row = witness(0, vec![CellValue::Int(2), CellValue::Null]);
        assert_eq!(violation(&table_t(), &claim, &row).unwrap(), "a = NULL: 2 rows");
    }

    #[test]
    fn violation_reports_a_missing_probe_and_cell() {
        let claim = duplicate_a_claim(copies_then_a(), "a");
        let far_probe = violation(&table_t(), &claim, &witness(3, vec![]));
        assert_eq!(far_probe, Err(ViolationError::MissingProbe { probe: 3 }));
        let short_row = violation(&table_t(), &claim, &witness(0, vec![CellValue::Int(2)]));
        assert_eq!(short_row, Err(ViolationError::MissingCell { column: column("a") }));

        let unknown_column = duplicate_a_claim(copies_then_a(), "ghost");
        let full_row = witness(0, vec![CellValue::Int(2), CellValue::Null]);
        let no_column = violation(&table_t(), &unknown_column, &full_row);
        assert_eq!(no_column, Err(ViolationError::MissingCell { column: column("ghost") }));

        let unknown_table = duplicate_a_claim(scan("ghost"), "a");
        let ir = violation(&table_t(), &unknown_table, &full_row);
        assert!(matches!(ir, Err(ViolationError::Ir(IrError::UnknownTable(_)))), "{ir:?}");
    }

    #[test]
    fn violation_error_texts_name_the_probe_and_the_column() {
        let missing_probe = ViolationError::MissingProbe { probe: 3 };
        assert_eq!(missing_probe.to_string(), "the witness names probe 3, which the claim lacks");
        let missing_cell = ViolationError::MissingCell { column: column("a") };
        assert_eq!(missing_cell.to_string(), "the witness row has no cell for `a`");
        let ir = ViolationError::from(IrError::EmptyProjection);
        assert_eq!(ir.to_string(), "projection must contain at least one item");
    }
}
