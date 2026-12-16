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

pub(crate) fn reject_duplicates<'a>(
    columns: impl Iterator<Item = &'a ColumnName>,
) -> Result<(), IrError> {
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
    use sqlws_ir::{Catalog, ColumnRef, JoinKind, RelationName, TableName};

    use super::*;
    use crate::shared::logic::always;
    use crate::testing::fixtures::{schema_catalog, table_instance, table_relation};
    use crate::testing::plans::scan;

    fn catalog() -> Catalog {
        schema_catalog(&[
            "t: a int, b int, id_int int, id_num numeric, text_col text, date_col date",
            "u: a int, b int, x int, y int, id_int int, id_num numeric, int_col int, \
             ts_col timestamp",
            "parent: id int, amount numeric, label text",
            "child: id int, parent_id int, amount int, note text",
            "extra: id int",
            "flags: on bool",
        ])
    }

    fn law() -> LawName {
        LawName::new("preserves_count")
    }

    fn name(text: &str) -> ColumnName {
        ColumnName::new(text)
    }

    fn names(list: &[&str]) -> Vec<ColumnName> {
        list.iter().map(|column| name(column)).collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(ColumnName, ColumnName)> {
        list.iter().map(|(input, output)| (name(input), name(output))).collect()
    }

    fn bind(list: &[(&str, &str)]) -> Result<By, LawError> {
        let catalog = catalog();
        let subject = Relation::from_plan(&catalog, scan("u", None)).unwrap();
        By::bind(&law(), &table_relation(&catalog, "t"), &subject, pairs(list))
    }

    #[test]
    fn bind_accepts_no_pairs_same_types_swapped_names_and_int_against_numeric() {
        let empty = bind(&[]).unwrap();
        let swapped = bind(&[("a", "b"), ("b", "a")]).unwrap();

        assert!(empty.is_empty());
        assert!(empty.slots().is_empty());
        assert_eq!(empty, By::default());
        assert!(!swapped.is_empty());
        assert_eq!(swapped.input_columns(), names(&["a", "b"]));
        assert_eq!(swapped.output_columns(), names(&["b", "a"]));
        assert_eq!(swapped.slots(), names(&["k0", "k1"]));
        assert!(bind(&[("id_int", "id_num")]).is_ok());
        assert!(bind(&[("id_num", "id_int")]).is_ok());
    }

    #[test]
    fn bind_rejects_duplicates_missing_columns_and_type_mismatches() {
        let duplicate = |column| LawError::Ir(IrError::DuplicateColumnName(name(column)));
        let mismatch = |input, input_type, output, output_type| LawError::KeyTypeMismatch {
            law: law(),
            input: name(input),
            input_type,
            output: name(output),
            output_type,
        };
        let unknown = LawError::Ir(IrError::UnknownColumn(ColumnRef::unqualified(name("zz"))));
        let cases: [(&[(&str, &str)], LawError); 5] = [
            (&[("a", "x"), ("a", "y")], duplicate("a")),
            (&[("a", "x"), ("b", "x")], duplicate("x")),
            (&[("a", "zz")], unknown),
            (
                &[("text_col", "int_col")],
                mismatch("text_col", SqlType::Text, "int_col", SqlType::Int),
            ),
            (
                &[("date_col", "ts_col")],
                mismatch("date_col", SqlType::Date, "ts_col", SqlType::Timestamp),
            ),
        ];

        for (list, expected) in cases {
            assert_eq!(bind(list), Err(expected));
        }
        assert_eq!(bind(&[("zz", "x")]).unwrap_err().to_string(), "unknown column `public.t.zz`");
    }

    #[test]
    fn same_keys_joins_null_groups() {
        let catalog = catalog();
        let t = table_relation(&catalog, "t");
        let by = By::bind(&law(), &t, &t, pairs(&[("a", "a")])).unwrap();
        let side = |alias| {
            let key = t.col(&name("a")).unwrap();
            t.clone().project(vec![(key, name("k0"))]).unwrap().rename(&RelationName::new(alias))
        };
        let (left, right) = (side("l").unwrap(), side("r").unwrap());

        let on = by.same_slots(&left, &right).unwrap();

        assert_eq!(
            on.clone().into_expression().to_string(),
            "(((l.k0 IS NOT NULL) AND (r.k0 IS NOT NULL)) AND (l.k0 = r.k0)) \
             OR ((l.k0 IS NULL) AND (r.k0 IS NULL))"
        );
        assert!(left.join(JoinKind::Left, right, on).is_ok());
    }

    #[test]
    fn key_cells_promote_int_to_numeric_and_row_keys_keep_null_and_duplicate_keys() {
        let numeric = |text| CellValue::Numeric(Numeric::parse_output(text).unwrap());
        let nan = CellValue::Numeric(Numeric::NaN);

        assert_eq!(key_cell(&CellValue::Int(2)), key_cell(&numeric("2.0")));
        assert_ne!(key_cell(&CellValue::Int(2)), key_cell(&numeric("2.5")));
        assert_eq!(key_cell(&CellValue::Null), key_cell(&CellValue::Null));
        assert_eq!(key_cell(&CellValue::Null), KeyCell::Null);
        assert_eq!(key_cell(&nan), key_cell(&nan));
        assert_ne!(key_cell(&CellValue::Text("2".to_owned())), key_cell(&CellValue::Int(2)));

        let rows = table_instance("k n", "NULL 2, NULL 2, a NULL");
        let empty = table_instance("k n", "");
        let (two, a) = (KeyCell::Numeric(Numeric::from_i128(2)), KeyCell::Text("a".to_owned()));

        assert_eq!(
            row_keys(&rows, &names(&["k", "n"])),
            Ok(vec![
                vec![KeyCell::Null, two.clone()],
                vec![KeyCell::Null, two],
                vec![a, KeyCell::Null]
            ])
        );
        assert_eq!(row_keys(&empty, &names(&["n"])), Ok(Vec::new()));
        assert_eq!(row_keys(&empty, &names(&["zz"])), Err(WorldError::MissingColumn(name("zz"))));
    }

    #[test]
    fn candidate_keys_prefers_same_name_and_caps_at_two() {
        let catalog = catalog();
        let parent = table_relation(&catalog, "parent");
        let child = table_relation(&catalog, "child");
        let extra = table_relation(&catalog, "extra");
        let child_with_extra = child.clone().join(JoinKind::Inner, extra, always()).unwrap();

        assert_eq!(
            candidate_keys(&parent, &child),
            [pairs(&[("id", "id")]), pairs(&[("id", "id"), ("amount", "amount")])]
        );
        assert_eq!(
            candidate_keys(&parent, &child_with_extra),
            [pairs(&[("amount", "amount")]), pairs(&[("amount", "amount"), ("id", "parent_id")])]
        );
        assert!(candidate_keys(&table_relation(&catalog, "flags"), &parent).is_empty());
    }

    #[test]
    fn bind_columns_and_same_columns_validate_single_table_keys() {
        let catalog = schema_catalog(&["t: a int, b text, blob opaque"]);
        let t = table_relation(&catalog, "t");
        let unknown = ColumnRef::qualified(TableName::public("t").qualifier(), name("zz"));
        let cases = [
            (&[][..], Ok(Vec::new())),
            (&["b", "blob", "a"], Ok(names(&["b", "blob", "a"]))),
            (&["a", "b", "a"], Err(IrError::DuplicateColumnName(name("a")))),
            (&["a", "zz"], Err(IrError::UnknownColumn(unknown))),
        ];
        for (columns, expected) in cases {
            assert_eq!(bind_columns(&t, names(columns)), expected, "{columns:?}");
        }

        let side = |alias| t.clone().rename(&RelationName::new(alias)).unwrap();
        let (left, right) = (side("l"), side("r"));
        assert_eq!(same_columns(&left, &right, &[]).unwrap().into_expression().to_string(), "TRUE");
        let on = same_columns(&left, &right, &names(&["a", "b"])).unwrap();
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
