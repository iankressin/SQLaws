use sqlws_ir::{AggOp, ColumnName, IrError, JoinKind, Piece, RelationName};

use crate::relation::Relation;
use crate::shared::logic::{all, always, eq, gt, int, is_not_null, is_null, is_true};

pub(crate) const MISSING_KEY: &str = "key";

#[derive(Debug, Clone)]
pub(crate) struct Repeated<'c> {
    pub(crate) rows: Relation<'c>,
    pub(crate) copies: ColumnName,
}

pub(crate) fn repeated<'c>(
    rows: Relation<'c>,
    keys: &[ColumnName],
) -> Result<Repeated<'c>, IrError> {
    let kept = rows.keep(keys)?;
    let copies = kept.fresh_name("copies");
    let groups = kept.group(keys, vec![(AggOp::count_star(), copies.clone())])?;
    let count = groups.col(&copies)?;
    let rows = groups.filter(is_true(gt(count, int(1))))?;
    Ok(Repeated { rows, copies })
}

/// Message pieces `{lead}{key} = {slot}, {key} = {slot}, ...` that name each key and its value.
pub(crate) fn key_values(
    lead: &str,
    keys: impl IntoIterator<Item = (ColumnName, ColumnName)>,
) -> Vec<Piece> {
    let mut pieces = Vec::new();
    for (position, (key, slot)) in keys.into_iter().enumerate() {
        let separator = if position == 0 { lead } else { ", " };
        pieces.extend([Piece::Text(format!("{separator}{key} = ")), Piece::Value(slot)]);
    }
    pieces
}

pub(crate) fn missing<'c>(
    wanted: Relation<'c>,
    wanted_key: &ColumnName,
    found: Relation<'c>,
    found_key: &ColumnName,
) -> Result<Relation<'c>, IrError> {
    let (k, hit, key) =
        (ColumnName::new("k"), ColumnName::new("hit"), ColumnName::new(MISSING_KEY));
    let (wanted_alias, found_alias) = (RelationName::new("wanted"), RelationName::new("found"));
    let (wanted_col, found_col) = (wanted.col(wanted_key)?, found.col(found_key)?);
    let wanted = wanted.project(vec![(wanted_col, k.clone())])?.rename(&wanted_alias)?;
    let found = found
        .project(vec![(found_col, k.clone()), (always().into_expression(), hit.clone())])?
        .rename(&found_alias)?;
    let (w, f, mark) = (wanted.col(&k)?, found.col(&k)?, found.col(&hit)?);
    // LEFT JOIN pads the right side with NULL when no row matches, so a NULL marker means no match.
    wanted
        .join(JoinKind::Left, found, is_true(eq(w.clone(), f)))?
        .filter(all([is_not_null(w.clone()), is_null(mark)]))?
        .project(vec![(w, key)])
}
