use super::GroupView;
use crate::test_support::*;

#[test]
fn extrema_skip_nulls_and_nonmembers_and_preserve_special_values() {
    let (neg_infinity, infinity) = (Some(Timestamp::NEG_INFINITY), Some(Timestamp::INFINITY));
    for (lo, hi) in [
        (int_val(Some(-1)), int_val(Some(3))),
        (date_val(Some(Date::NEG_INFINITY)), date_val(Some(Date::INFINITY))),
        (timestamp_val(neg_infinity), timestamp_val(infinity)),
        (timestamptz_val(neg_infinity), timestamptz_val(infinity)),
        (numeric_val(Some("-1.23")), numeric_val(Some("0.1"))),
        (numeric_val(Some("-Infinity")), numeric_val(Some("Infinity"))),
        (numeric_val(Some("Infinity")), numeric_val(Some("NaN"))),
    ] {
        let ty = lo.sql_type();
        let schema = [col_meta(None, "v", ty)];
        let rows = [SymVal::null_of_type(ty), hi.clone(), lo.clone(), lo.clone()]
            .map(|v| sym_row(true, vec![v]));
        let extreme = |direction, members: [bool; 4]| {
            let group = GroupView::new(&schema, &rows, members.map(Bool::from_bool).to_vec());
            group.extreme(0, direction).unwrap()
        };
        for (direction, expected) in [(SortDirection::Asc, &lo), (SortDirection::Desc, &hi)] {
            assert_same_val(&extreme(direction, [true; 4]), expected);
            assert_same_val(&extreme(direction, [true, true, false, false]), &hi);
            assert!(eval_z3_bool(extreme(direction, [true, false, false, false]).is_null()));
            let empty = GroupView::new(&schema, &[], Vec::new()).extreme(0, direction).unwrap();
            assert!(eval_z3_bool(empty.is_null()));
        }
    }
}
