use super::{COMMON_DIVISORS, Divisions, Divisors, Whole, quotient_facts, remainder_facts};
use crate::rounding::rounded_quotient;
use crate::test_support::*;

const DIVIDENDS: [i64; 9] = [0, 1, -1, 7, -7, 12, -12, 13, -13];
const WHOLE_DIVISORS: [i64; 10] = [1, -1, 2, -2, 3, -3, 7, -7, 100, -100];

fn decimal(text: &str) -> Decimal {
    Decimal::from_plain_str(text).unwrap()
}

fn whole(op: Whole, dividend: i64, divisor: i64) -> i64 {
    match op {
        Whole::Quotient => dividend / divisor,
        Whole::Remainder => dividend % divisor,
    }
}

fn symbolic(name: &str) -> SymInt {
    SymInt { is_null: Bool::new_const(format!("{name}_null")), val: Int::new_const(name) }
}

fn symbolic_numeric(name: &str) -> SymNumeric {
    SymNumeric {
        is_null: Bool::from_bool(false),
        val: SymNumericVal::finite(Real::new_const(name)),
    }
}

fn listed(values: &[&str]) -> Divisors {
    Divisors::Listed(values.iter().map(|text| decimal(text)).collect())
}

fn assert_only(constraints: &[Bool], equal: &Bool, context: &str) {
    assert_eq!(check(constraints, []), SatResult::Sat, "{context}");
    assert_eq!(check(constraints, [equal.not()]), SatResult::Unsat, "{context}");
}

#[test]
fn integer_division_drops_the_fraction_and_a_remainder_has_the_sign_of_the_dividend() {
    for (dividend, divisor, quotient, remainder) in
        [(7, 2, 3, 1), (-7, 2, -3, -1), (7, -2, -3, 1), (-7, -2, 3, -1), (0, -2, 0, 0)]
    {
        assert_eq!(whole(Whole::Quotient, dividend, divisor), quotient);
        assert_eq!(whole(Whole::Remainder, dividend, divisor), remainder);
    }
    let divisors = listed(&["7", "-7", "100", "-100"]);
    for op in [Whole::Quotient, Whole::Remainder] {
        for (dividend, divisor) in
            DIVIDENDS.iter().flat_map(|&a| WHOLE_DIVISORS.iter().map(move |&b| (a, b)))
        {
            let context = format!("{dividend} {op:?} {divisor}");
            let expected = mk_int(false, whole(op, dividend, divisor));
            let constant = Divisions::new(&Divisors::Any)
                .integers(op, &mk_int(false, dividend), &mk_int(false, divisor))
                .unwrap();
            assert_same_val(&SymVal::Int(constant), &SymVal::Int(expected.clone()));
            let divisions = Divisions::new(&divisors);
            let (a, b) = (symbolic("a"), symbolic("b"));
            let result = SymVal::Int(divisions.integers(op, &a, &b).unwrap());
            let mut constraints = divisions.constraints();
            constraints.extend([a.is_null.not(), b.is_null.not()]);
            constraints
                .extend([a.val.eq(Int::from_i64(dividend)), b.val.eq(Int::from_i64(divisor))]);
            let equal = result.is_not_distinct_from(&SymVal::Int(expected)).unwrap();
            assert_only(&constraints, &equal, &context);
        }
    }
}

#[test]
fn null_operands_give_null_and_a_listed_zero_divisor_has_no_value() {
    for divisors in [Divisors::Any, listed(&[])] {
        let divisions = Divisions::new(&divisors);
        let (a, b) = (symbolic("a"), symbolic("b"));
        let whole = divisions.integers(Whole::Quotient, &a, &b).unwrap();
        let rest = divisions.integers(Whole::Remainder, &a, &b).unwrap();
        let (x, y) = (symbolic_numeric("x"), symbolic_numeric("y"));
        let null = SymNumeric { is_null: Bool::from_bool(true), ..y.clone() };
        let ratio = divisions.numerics(2, &x, &null).unwrap();
        let constraints = divisions.constraints();
        for is_null in [&whole.is_null, &rest.is_null] {
            for operand in [&a, &b] {
                assert_unsat(
                    constraints.iter().cloned().chain([operand.is_null.clone(), is_null.not()]),
                );
            }
        }
        assert_unsat(constraints.iter().cloned().chain([ratio.is_null.not()]));
    }
    let exact = listed(&[]);
    let divisions = Divisions::new(&exact);
    let (a, b) = (symbolic("a"), symbolic("b"));
    let whole = divisions.integers(Whole::Quotient, &a, &b).unwrap();
    let (x, y) = (symbolic_numeric("x"), symbolic_numeric("y"));
    let ratio = divisions.numerics(2, &x, &y).unwrap();
    let mut constraints = divisions.constraints();
    constraints.extend([b.val.eq(Int::from_i64(0)), y.val.finite.eq(real_zero())]);
    assert_eq!(check(&constraints, []), SatResult::Sat);
    assert_unsat(constraints.iter().cloned().chain([whole.is_null.not()]));
    assert_unsat(constraints.iter().cloned().chain([ratio.is_null.not()]));
}

#[test]
fn facts_about_an_unknown_result_hold_for_every_exact_result() {
    let holds = |facts: Vec<Bool>, context: &str| {
        for (index, fact) in facts.iter().enumerate() {
            assert!(eval_z3_bool(fact), "fact {index} for {context}");
        }
    };
    let real = |value: i64| Real::from_int(&Int::from_i64(value));
    for dividend in DIVIDENDS {
        for divisor in WHOLE_DIVISORS {
            let context = format!("{dividend} and {divisor}");
            let operands = (real(dividend), real(divisor));
            let quotient = real(whole(Whole::Quotient, dividend, divisor));
            holds(quotient_facts(&operands.0, &operands.1, &quotient), &context);
            let remainder = real(whole(Whole::Remainder, dividend, divisor));
            holds(remainder_facts(&operands.0, &operands.1, &remainder), &context);
        }
        for result in [-1, 0, 5] {
            holds(quotient_facts(&real(dividend), &real_zero(), &real(result)), "zero");
            holds(remainder_facts(&real(dividend), &real_zero(), &real(result)), "zero");
        }
    }
    let numbers = ["0", "0.01", "-0.01", "0.99", "-1", "1", "1.01", "-1.5", "3", "99999999.99"];
    for dividend in numbers {
        for divisor in numbers.into_iter().filter(|text| *text != "0") {
            let (a, b) = (numeric_sym(dividend).finite, numeric_sym(divisor).finite);
            let quotient = rounded_quotient(&a, &decimal(divisor), 2, None).unwrap();
            holds(quotient_facts(&a, &b, &quotient), &format!("{dividend} / {divisor}"));
        }
    }
}

#[test]
fn numeric_quotients_follow_the_rules_for_nan_and_infinity() {
    for (dividend, divisor, expected) in [
        ("1", "4", "0.25"),
        ("NaN", "4", "NaN"),
        ("4", "NaN", "NaN"),
        ("Infinity", "4", "Infinity"),
        ("Infinity", "-4", "-Infinity"),
        ("-Infinity", "-4", "Infinity"),
        ("4", "Infinity", "0"),
        ("4", "-Infinity", "0"),
        ("Infinity", "-Infinity", "NaN"),
        ("Infinity", "NaN", "NaN"),
    ] {
        for divisors in [Divisors::Any, listed(&[])] {
            let operand = |text| SymNumeric::non_null(numeric_sym(text));
            let divisions = Divisions::new(&divisors);
            let result = divisions.numerics(0, &operand(dividend), &operand(divisor)).unwrap();
            let equal =
                Bool::and(&[&result.is_null.not(), &result.val.equals(&numeric_sym(expected))]);
            let context = format!("{dividend} / {divisor} with {divisors:?}");
            assert_only(&divisions.constraints(), &equal, &context);
        }
    }
}

#[test]
fn the_same_operands_give_the_same_unknown_quotient_and_swapped_operands_need_not() {
    let divisions = Divisions::new(&Divisors::Any);
    let (x, y) = (symbolic_numeric("x"), symbolic_numeric("y"));
    let quotient = |a, b, scale| divisions.numerics(scale, a, b).unwrap().val.finite;
    let (first, again, swapped, wider) =
        (quotient(&x, &y, 2), quotient(&x, &y, 2), quotient(&y, &x, 2), quotient(&x, &y, 9));
    let constraints = divisions.constraints();
    assert_eq!(check(&constraints, [first.eq(&again).not()]), SatResult::Unsat);
    assert_eq!(check(&constraints, [first.eq(&swapped).not()]), SatResult::Sat);
    assert_eq!(check(&constraints, [first.eq(&wider).not()]), SatResult::Sat);
    let model = |values: [i64; 2]| {
        let solver = Solver::new();
        for (operand, value) in [&x, &y].into_iter().zip(values) {
            solver.assert(operand.val.finite.eq(Real::from_rational(value, 4)));
        }
        assert_eq!(solver.check(), SatResult::Sat);
        let chosen = divisions.chosen_divisors(&solver.get_model().unwrap()).unwrap();
        chosen.iter().map(ToString::to_string).collect::<Vec<_>>()
    };
    assert_eq!(model([1, 17]), ["0.25", "4.25"]);
    assert_eq!(model([0, 17]), ["4.25"]);
}

#[test]
fn listed_divisors_allow_only_values_that_the_column_can_hold() {
    let common = COMMON_DIVISORS.map(decimal);
    assert!(common.iter().all(|divisor| !divisor.is_zero()));
    for (scale, value, expected) in [
        (0, "4.25", SatResult::Unsat),
        (2, "4.25", SatResult::Sat),
        (0, "0.5", SatResult::Unsat),
        (1, "0.5", SatResult::Sat),
        (2, "6", SatResult::Unsat),
        (2, "0", SatResult::Sat),
    ] {
        let divisors = listed(&["4.25"]);
        let divisions = Divisions::new(&divisors);
        let y = symbolic_numeric("y");
        divisions.numerics(scale, &symbolic_numeric("x"), &y).unwrap();
        let chosen = y.val.finite.eq(numeric_sym(value).finite);
        assert_eq!(check(&divisions.constraints(), [chosen]), expected, "{value} at {scale}");
    }
}
