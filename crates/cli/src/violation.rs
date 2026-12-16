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
    const THREE_LAWS: &str =
        "-- @law unique(a)\n-- @law not_null(a)\n-- @law unique(b)\nSELECT a, b FROM t";
    const SUM_LAW: &str = "-- @law preserves_sum(t.a -> total)\nSELECT SUM(a) AS total FROM t";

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
        let a = ColumnDef { name: column("a"), ty: SqlType::Int.into(), nullable: true };
        let tables = BTreeMap::from([(TableName::public("t"), TableSchema { columns: vec![a] })]);
        Catalog { tables }
    }

    fn scan(table: &str) -> RelationalExpression {
        RelationalExpression::Scan { table: TableName::public(table), alias: None }
    }

    fn copies_then_a() -> RelationalExpression {
        let copies = AggregateExpression { op: AggOp::count_star(), alias: column("copies") };
        let group_by = vec![ColumnRef::unqualified(column("a"))];
        let input = Box::new(scan("t"));
        let groups = RelationalExpression::Aggregate { input, group_by, aggregates: vec![copies] };
        let reference = |name| ScalarExpression::Column(ColumnRef::unqualified(column(name)));
        let items = ["copies", "a"]
            .map(|name| ProjectionItem { expr: reference(name), alias: column(name) });
        RelationalExpression::Project { input: Box::new(groups), items: items.to_vec() }
    }

    fn duplicate_a_claim(rows: RelationalExpression, value_column: &str) -> Claim {
        let text = |text: &str| Piece::Text(String::from(text));
        let (value, count) = (Piece::Value(column(value_column)), Piece::Count(column("copies")));
        let says = Message(vec![text("a = "), value, text(": "), count, text(" rows")]);
        let law = LawName::new("unique");
        let label = ClaimLabel { law, text: String::from("unique(a)"), part_of: None, on: None };
        Claim { label, probes: vec![Probe { rows, says }] }
    }

    #[test]
    fn violation_fills_each_piece_of_lowered_law_claims() {
        use CellValue::{Int, Null};
        let cases = [
            (THREE_LAWS, 0, vec![Null, Int(2)], "a = NULL: 2 rows"),
            (THREE_LAWS, 1, vec![Null, text("x")], "a is NULL"),
            (THREE_LAWS, 2, vec![text("x"), Int(3)], "b = \"x\": 3 rows"),
            (SUM_LAW, 0, vec![Null, Int(5)], "SUM(total) = 5, SUM(public.t.a) = NULL"),
        ];
        for (sql, index, cells, expected) in cases {
            let (catalog, claims) = law_claims(sql);
            assert_eq!(claims.len(), sql.matches("@law").count(), "one claim per law in {sql}");
            let described = violation(&catalog, &claims[index], &witness(0, cells)).unwrap();
            assert_eq!(described, expected, "{sql}");
        }
    }

    #[test]
    fn violation_reads_cells_by_probe_column_and_reports_missing_probes_cells_and_tables() {
        use CellValue::{Int, Null};
        use ViolationError::{Ir, MissingCell, MissingProbe};
        let full_row = || witness(0, vec![Int(2), Null]);
        let missing = |name| Err(MissingCell { column: column(name) });
        let unknown_table = IrError::UnknownTable(TableName::public("ghost").qualifier());
        let cases = [
            (copies_then_a(), "a", full_row(), Ok("a = NULL: 2 rows")),
            (copies_then_a(), "a", witness(3, vec![]), Err(MissingProbe { probe: 3 })),
            (copies_then_a(), "a", witness(0, vec![Int(2)]), missing("a")),
            (copies_then_a(), "ghost", full_row(), missing("ghost")),
            (scan("ghost"), "a", full_row(), Err(Ir(unknown_table))),
        ];
        for (rows, value_column, witness, expected) in cases {
            let claim = duplicate_a_claim(rows, value_column);
            let described = violation(&table_t(), &claim, &witness);
            assert_eq!(described, expected.map(String::from), "{witness:?}");
        }
    }

    #[test]
    fn violation_error_texts_name_the_probe_and_the_column() {
        use ViolationError::{MissingCell, MissingProbe};
        let cases = [
            (MissingProbe { probe: 3 }, "the witness names probe 3, which the claim lacks"),
            (MissingCell { column: column("a") }, "the witness row has no cell for `a`"),
            (IrError::EmptyProjection.into(), "projection must contain at least one item"),
        ];
        for (error, expected) in cases {
            assert_eq!(error.to_string(), expected);
        }
    }
}
