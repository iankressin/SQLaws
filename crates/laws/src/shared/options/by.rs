use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{
    CellValue, ColumnName, Date, IrError, LawName, Numeric, SqlType, TableInstance, Timestamp,
};

use crate::law::LawError;
use crate::relation::Relation;
use crate::shared::logic::{TwoValued, all, same};
use crate::shared::totals::summable;
use crate::shared::world::{WorldError, key_rows};

const MOST_CANDIDATE_KEYS: usize = 2;

#[derive(Debug, Clone, Default, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct By {
    pairs: Vec<(ColumnName, ColumnName)>,
}

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum KeyCell {
    Null,
    Numeric(Numeric),
    Bool(bool),
    Text(String),
    Date(Date),
    Timestamp(Timestamp),
    TimestampTz(Timestamp),
    Opaque(String),
}

impl By {
    pub(crate) fn bind(
        law: &LawName,
        input: &Relation<'_>,
        output: &Relation<'_>,
        pairs: Vec<(ColumnName, ColumnName)>,
    ) -> Result<Self, LawError> {
        if pairs.is_empty() {
            return Ok(Self::default());
        }
        reject_duplicates(pairs.iter().map(|(input_column, _)| input_column))?;
        reject_duplicates(pairs.iter().map(|(_, output_column)| output_column))?;
        for (input_column, output_column) in &pairs {
            let input_type = input.column_type(input_column)?;
            let output_type = output.column_type(output_column)?;
            if !keys_comparable(input_type, output_type) {
                return Err(LawError::KeyTypeMismatch {
                    law: law.clone(),
                    input: input_column.clone(),
                    input_type,
                    output: output_column.clone(),
                    output_type,
                });
            }
        }
        Ok(Self { pairs })
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    pub(crate) fn input_columns(&self) -> Vec<ColumnName> {
        self.pairs.iter().map(|(input_column, _)| input_column.clone()).collect()
    }

    pub(crate) fn output_columns(&self) -> Vec<ColumnName> {
        self.pairs.iter().map(|(_, output_column)| output_column.clone()).collect()
    }

    pub(crate) fn slots(&self) -> Vec<ColumnName> {
        (0..self.pairs.len()).map(|index| ColumnName::new(format!("k{index}"))).collect()
    }

    pub(crate) fn same_slots(
        &self,
        left: &Relation<'_>,
        right: &Relation<'_>,
    ) -> Result<TwoValued, IrError> {
        let slot_pairs: Vec<_> =
            self.slots().into_iter().map(|slot| (slot.clone(), slot)).collect();
        same_keys(left, right, &slot_pairs)
    }
}

fn reject_duplicates<'a>(columns: impl Iterator<Item = &'a ColumnName>) -> Result<(), IrError> {
    let mut seen = BTreeSet::new();
    for column in columns {
        if !seen.insert(column) {
            return Err(IrError::DuplicateColumnName(column.clone()));
        }
    }
    Ok(())
}

// SQL compares INT with NUMERIC by promoting the INT, so `2 = 2.0` is TRUE across key columns.
pub(crate) fn keys_comparable(left: SqlType, right: SqlType) -> bool {
    left == right || (summable(left) && summable(right))
}

pub(crate) fn same_keys(
    left: &Relation<'_>,
    right: &Relation<'_>,
    pairs: &[(ColumnName, ColumnName)],
) -> Result<TwoValued, IrError> {
    let parts = pairs
        .iter()
        .map(|(left_column, right_column)| {
            Ok(same(left.col(left_column)?, right.col(right_column)?))
        })
        .collect::<Result<Vec<_>, IrError>>()?;
    Ok(all(parts))
}

pub(crate) fn bind_columns(
    subject: &Relation<'_>,
    columns: Vec<ColumnName>,
) -> Result<Vec<ColumnName>, IrError> {
    reject_duplicates(columns.iter())?;
    for column in &columns {
        subject.column_type(column)?;
    }
    Ok(columns)
}

// SQL GROUP BY puts every NULL key in one group, so two NULL keys are the same key here.
pub(crate) fn same_columns(
    left: &Relation<'_>,
    right: &Relation<'_>,
    columns: &[ColumnName],
) -> Result<TwoValued, IrError> {
    let pairs: Vec<_> = columns.iter().map(|column| (column.clone(), column.clone())).collect();
    same_keys(left, right, &pairs)
}

// SQL promotes INT to NUMERIC when comparing them, so the INT key 2 and the NUMERIC key 2.0 fall in
// one group.
pub(crate) fn key_cell(cell: &CellValue) -> KeyCell {
    match cell {
        CellValue::Null => KeyCell::Null,
        CellValue::Int(units) => KeyCell::Numeric(Numeric::from_i128(*units)),
        CellValue::Numeric(numeric) => KeyCell::Numeric(numeric.clone()),
        CellValue::Bool(value) => KeyCell::Bool(*value),
        CellValue::Text(text) => KeyCell::Text(text.clone()),
        CellValue::Date(date) => KeyCell::Date(*date),
        CellValue::Timestamp(timestamp) => KeyCell::Timestamp(*timestamp),
        CellValue::TimestampTz(timestamp) => KeyCell::TimestampTz(*timestamp),
        CellValue::Opaque(text) => KeyCell::Opaque(text.clone()),
    }
}

pub(crate) fn row_keys(
    rows: &TableInstance,
    columns: &[ColumnName],
) -> Result<Vec<Vec<KeyCell>>, WorldError> {
    let keys = key_rows(rows, columns)?;
    Ok(keys.into_iter().map(|key| key.into_iter().map(key_cell).collect()).collect())
}

pub(crate) fn candidate_keys(
    input: &Relation<'_>,
    output: &Relation<'_>,
) -> Vec<Vec<(ColumnName, ColumnName)>> {
    let inputs = unique_columns(input);
    let outputs = unique_columns(output);
    let same_name = outputs.iter().filter_map(|output_column| {
        let input_column = inputs.iter().find(|input_column| input_column.0 == output_column.0)?;
        Some((input_column, output_column))
    });
    let any_name = outputs.iter().flat_map(|output_column| {
        inputs.iter().map(move |input_column| (input_column, output_column))
    });
    let mut chosen: Vec<(ColumnName, ColumnName)> = Vec::new();
    for ((input_name, input_type), (output_name, output_type)) in same_name.chain(any_name) {
        let taken = chosen.iter().any(|(input_taken, output_taken)| {
            input_taken == input_name || output_taken == output_name
        });
        if !taken
            && chosen.len() < MOST_CANDIDATE_KEYS
            && keys_comparable(*input_type, *output_type)
        {
            chosen.push((input_name.clone(), output_name.clone()));
        }
    }
    (1..=chosen.len()).map(|length| chosen.iter().take(length).cloned().collect()).collect()
}

pub(crate) fn unique_columns(relation: &Relation<'_>) -> Vec<(ColumnName, SqlType)> {
    let columns = &relation.columns().columns;
    let mut uses: BTreeMap<&ColumnName, usize> = BTreeMap::new();
    for column in columns {
        uses.entry(&column.name).and_modify(|count| *count = count.saturating_add(1)).or_insert(1);
    }
    columns
        .iter()
        .filter(|column| uses.get(&column.name) == Some(&1))
        .map(|column| (column.name.clone(), column.ty.sql))
        .collect()
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{
        Catalog, CellValue, ColumnName, ColumnRef, Decimal, IrError, JoinKind, LawName, Numeric,
        RelationName, RelationalExpression, Row, SqlType, TableInstance, TableName,
    };

    use super::{By, KeyCell, bind_columns, candidate_keys, key_cell, row_keys, same_columns};
    use crate::law::LawError;
    use crate::relation::Relation;
    use crate::shared::logic::always;
    use crate::shared::world::WorldError;
    use crate::testing::public_catalog;

    fn catalog() -> Catalog {
        public_catalog(&[
            (
                "t",
                &[
                    ("a", SqlType::Int),
                    ("b", SqlType::Int),
                    ("id_int", SqlType::Int),
                    ("id_num", SqlType::Numeric),
                    ("text_col", SqlType::Text),
                    ("date_col", SqlType::Date),
                ],
            ),
            (
                "u",
                &[
                    ("a", SqlType::Int),
                    ("b", SqlType::Int),
                    ("x", SqlType::Int),
                    ("y", SqlType::Int),
                    ("id_int", SqlType::Int),
                    ("id_num", SqlType::Numeric),
                    ("int_col", SqlType::Int),
                    ("ts_col", SqlType::Timestamp),
                ],
            ),
            (
                "parent",
                &[("id", SqlType::Int), ("amount", SqlType::Numeric), ("label", SqlType::Text)],
            ),
            (
                "child",
                &[
                    ("id", SqlType::Int),
                    ("parent_id", SqlType::Int),
                    ("amount", SqlType::Int),
                    ("note", SqlType::Text),
                ],
            ),
            ("extra", &[("id", SqlType::Int)]),
            ("flags", &[("on", SqlType::Bool)]),
        ])
    }

    fn law() -> LawName {
        LawName::new("preserves_count")
    }

    fn name(text: &str) -> ColumnName {
        ColumnName::new(text)
    }

    fn scan<'c>(catalog: &'c Catalog, table: &str) -> Relation<'c> {
        Relation::from_table(catalog, &TableName::public(table)).unwrap()
    }

    fn subject<'c>(catalog: &'c Catalog, table: &str) -> Relation<'c> {
        let plan = RelationalExpression::Scan { table: TableName::public(table), alias: None };
        Relation::from_plan(catalog, plan).unwrap()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(ColumnName, ColumnName)> {
        list.iter().map(|(input, output)| (name(input), name(output))).collect()
    }

    fn bind(list: &[(&str, &str)]) -> Result<By, LawError> {
        let catalog = catalog();
        By::bind(&law(), &scan(&catalog, "t"), &subject(&catalog, "u"), pairs(list))
    }

    fn numeric(text: &str) -> CellValue {
        CellValue::Numeric(Numeric::Finite(Decimal::from_plain_str(text).unwrap()))
    }

    #[test]
    fn empty_pairs_binds_as_empty() {
        let by = bind(&[]).unwrap();

        assert!(by.is_empty());
        assert!(by.slots().is_empty());
        assert_eq!(by, By::default());
    }

    #[test]
    fn bind_accepts_same_types_swapped_names_and_int_against_numeric() {
        let swapped = bind(&[("a", "b"), ("b", "a")]).unwrap();

        assert!(!swapped.is_empty());
        assert_eq!(swapped.input_columns(), [name("a"), name("b")]);
        assert_eq!(swapped.output_columns(), [name("b"), name("a")]);
        assert_eq!(swapped.slots(), [name("k0"), name("k1")]);
        assert!(bind(&[("id_int", "id_num")]).is_ok());
        assert!(bind(&[("id_num", "id_int")]).is_ok());
    }

    #[test]
    fn bind_rejects_duplicates_missing_columns_and_type_mismatches() {
        let duplicate =
            |column: &str| Err(LawError::Ir(IrError::DuplicateColumnName(name(column))));
        let mismatch = |input: &str, input_type, output: &str, output_type| {
            Err(LawError::KeyTypeMismatch {
                law: law(),
                input: name(input),
                input_type,
                output: name(output),
                output_type,
            })
        };

        assert_eq!(bind(&[("a", "x"), ("a", "y")]), duplicate("a"));
        assert_eq!(bind(&[("a", "x"), ("b", "x")]), duplicate("x"));
        assert_eq!(bind(&[("zz", "x")]).unwrap_err().to_string(), "unknown column `public.t.zz`");
        assert_eq!(
            bind(&[("a", "zz")]),
            Err(LawError::Ir(IrError::UnknownColumn(ColumnRef::unqualified(name("zz")))))
        );
        assert_eq!(
            bind(&[("text_col", "int_col")]),
            mismatch("text_col", SqlType::Text, "int_col", SqlType::Int)
        );
        assert_eq!(
            bind(&[("date_col", "ts_col")]),
            mismatch("date_col", SqlType::Date, "ts_col", SqlType::Timestamp)
        );
    }

    #[test]
    fn same_keys_joins_null_groups() {
        let catalog = catalog();
        let t = scan(&catalog, "t");
        let by = By::bind(&law(), &t, &t, pairs(&[("a", "a")])).unwrap();
        let side = |alias: &str| {
            let key = t.col(&name("a")).unwrap();
            t.clone().project(vec![(key, name("k0"))]).unwrap().rename(&RelationName::new(alias))
        };
        let (left, right) = (side("l").unwrap(), side("r").unwrap());

        let on = by.same_slots(&left, &right).unwrap();
        let shape = on.clone().into_expression().to_string();
        let joined = left.join(JoinKind::Left, right, on);

        assert!(joined.is_ok());
        assert_eq!(
            shape,
            "(((l.k0 IS NOT NULL) AND (r.k0 IS NOT NULL)) AND (l.k0 = r.k0)) \
             OR ((l.k0 IS NULL) AND (r.k0 IS NULL))"
        );
    }

    #[test]
    fn key_cell_promotes_int_to_numeric() {
        let nan = CellValue::Numeric(Numeric::NaN);

        assert_eq!(key_cell(&CellValue::Int(2)), key_cell(&numeric("2.0")));
        assert_ne!(key_cell(&CellValue::Int(2)), key_cell(&numeric("2.5")));
        assert_eq!(key_cell(&CellValue::Null), key_cell(&CellValue::Null));
        assert_eq!(key_cell(&CellValue::Null), KeyCell::Null);
        assert_eq!(key_cell(&nan), key_cell(&nan));
        assert_ne!(key_cell(&CellValue::Text("2".to_owned())), key_cell(&CellValue::Int(2)));
    }

    #[test]
    fn row_keys_keep_null_and_duplicate_keys_and_check_columns_on_empty_rows() {
        let columns = vec![name("k"), name("n")];
        let row = |key: CellValue, n: CellValue| Row { cells: vec![key, n] };
        let rows = TableInstance {
            columns: columns.clone(),
            rows: vec![
                row(CellValue::Null, CellValue::Int(2)),
                row(CellValue::Null, CellValue::Int(2)),
                row(CellValue::Text("a".to_owned()), CellValue::Null),
            ],
        };
        let empty = TableInstance { columns, rows: Vec::new() };
        let two = KeyCell::Numeric(Numeric::from_i128(2));

        assert_eq!(
            row_keys(&rows, &[name("k"), name("n")]),
            Ok(vec![
                vec![KeyCell::Null, two.clone()],
                vec![KeyCell::Null, two],
                vec![KeyCell::Text("a".to_owned()), KeyCell::Null],
            ])
        );
        assert_eq!(row_keys(&empty, &[name("n")]), Ok(Vec::new()));
        assert_eq!(row_keys(&empty, &[name("zz")]), Err(WorldError::MissingColumn(name("zz"))));
    }

    #[test]
    fn candidate_keys_prefers_same_name_and_caps_at_two() {
        let catalog = catalog();
        let parent = scan(&catalog, "parent");
        let child = scan(&catalog, "child");
        let child_with_extra =
            child.clone().join(JoinKind::Inner, scan(&catalog, "extra"), always()).unwrap();

        assert_eq!(
            candidate_keys(&parent, &child),
            [pairs(&[("id", "id")]), pairs(&[("id", "id"), ("amount", "amount")])]
        );
        assert_eq!(
            candidate_keys(&parent, &child_with_extra),
            [pairs(&[("amount", "amount")]), pairs(&[("amount", "amount"), ("id", "parent_id")])]
        );
        assert!(candidate_keys(&scan(&catalog, "flags"), &parent).is_empty());
    }

    #[test]
    fn bind_columns_and_same_columns_validate_single_table_keys() {
        let catalog = public_catalog(&[(
            "t",
            &[("a", SqlType::Int), ("b", SqlType::Text), ("blob", SqlType::Opaque)],
        )]);
        let t = scan(&catalog, "t");
        let columns = |names: &[&str]| names.iter().map(|column| name(column)).collect::<Vec<_>>();

        assert_eq!(bind_columns(&t, Vec::new()), Ok(Vec::new()));
        assert_eq!(
            bind_columns(&t, columns(&["b", "blob", "a"])),
            Ok(columns(&["b", "blob", "a"]))
        );
        assert_eq!(
            bind_columns(&t, columns(&["a", "b", "a"])),
            Err(IrError::DuplicateColumnName(name("a")))
        );
        assert_eq!(
            bind_columns(&t, columns(&["a", "zz"])),
            Err(IrError::UnknownColumn(ColumnRef::qualified(
                TableName::public("t").qualifier(),
                name("zz")
            )))
        );

        let side = |alias: &str| t.clone().rename(&RelationName::new(alias)).unwrap();
        let (left, right) = (side("l"), side("r"));
        assert_eq!(same_columns(&left, &right, &[]).unwrap().into_expression().to_string(), "TRUE");
        let on = same_columns(&left, &right, &columns(&["a", "b"])).unwrap();
        assert_eq!(
            on.clone().into_expression().to_string(),
            "((((l.a IS NOT NULL) AND (r.a IS NOT NULL)) AND (l.a = r.a)) \
             OR ((l.a IS NULL) AND (r.a IS NULL))) \
             AND ((((l.b IS NOT NULL) AND (r.b IS NOT NULL)) AND (l.b = r.b)) \
             OR ((l.b IS NULL) AND (r.b IS NULL)))"
        );
        assert!(left.join(JoinKind::Inner, right, on).is_ok());
    }
}
