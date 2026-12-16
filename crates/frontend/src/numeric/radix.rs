use sqlws_ir::numeric::MAX_INTEGER_DIGITS;
use sqlws_ir::{Decimal, NumericParseError};

use super::cursor::Cursor;

const LIMB_BASE: u64 = 1_000_000_000;
const LIMB_DIGITS: usize = 9;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum Radix {
    Binary,
    Octal,
    Hexadecimal,
}

impl Radix {
    const fn bits_per_digit(self) -> u32 {
        match self {
            Self::Binary => 1,
            Self::Octal => 3,
            Self::Hexadecimal => 4,
        }
    }

    // PostgreSQL folds non-decimal digits into the result in int64-sized groups and checks the
    // numeric weight limit each time a full group is folded, so an overflow found at a group
    // boundary wins over a later syntax error.
    const fn group_len(self) -> u32 {
        match self {
            Self::Binary => 62,
            Self::Octal => 20,
            Self::Hexadecimal => 15,
        }
    }

    fn digit_value(self, byte: u8) -> Option<u64> {
        let value = u64::from(char::from(byte).to_digit(16)?);
        (value >> self.bits_per_digit() == 0).then_some(value)
    }
}

#[derive(Debug, Default)]
struct Group {
    value: u64,
    bits: u32,
    len: u32,
}

#[derive(Debug, Default)]
struct DecimalLimbs {
    limbs: Vec<u64>,
}

impl DecimalLimbs {
    fn fold(&mut self, group: &Group) {
        let low_bits = group.bits / 2;
        self.shift_add(group.bits - low_bits, group.value >> low_bits);
        self.shift_add(low_bits, group.value & ((1 << low_bits) - 1));
    }

    fn shift_add(&mut self, bits: u32, addend: u64) {
        let mut carry = addend;
        for limb in &mut self.limbs {
            let shifted = (*limb << bits) + carry;
            carry = shifted / LIMB_BASE;
            *limb = shifted - carry * LIMB_BASE;
        }
        while carry > 0 {
            let high = carry / LIMB_BASE;
            self.limbs.push(carry - high * LIMB_BASE);
            carry = high;
        }
    }

    fn digit_count(&self) -> usize {
        let Some((top, lower)) = self.limbs.split_last() else { return 0 };
        lower.len() * LIMB_DIGITS + top.to_string().len()
    }

    fn overflows_numeric(&self) -> bool {
        !u32::try_from(self.digit_count()).is_ok_and(|digits| digits <= MAX_INTEGER_DIGITS)
    }

    fn to_digits(&self) -> String {
        let mut limbs = self.limbs.iter().rev();
        let mut digits = limbs.next().map(u64::to_string).unwrap_or_default();
        for limb in limbs {
            let text = limb.to_string();
            digits.extend(std::iter::repeat_n('0', LIMB_DIGITS.saturating_sub(text.len())));
            digits.push_str(&text);
        }
        digits
    }
}

#[derive(Debug)]
struct IntegerScan {
    radix: Radix,
    total: DecimalLimbs,
    group: Group,
    saw_digit: bool,
}

impl IntegerScan {
    fn new(radix: Radix) -> Self {
        Self { radix, total: DecimalLimbs::default(), group: Group::default(), saw_digit: false }
    }

    fn push_digit(&mut self, digit: u64) -> Result<(), NumericParseError> {
        if self.group.len == self.radix.group_len() {
            self.fold_group()?;
        }
        self.group.value = (self.group.value << self.radix.bits_per_digit()) | digit;
        self.group.bits += self.radix.bits_per_digit();
        self.group.len += 1;
        self.saw_digit = true;
        Ok(())
    }

    fn fold_group(&mut self) -> Result<(), NumericParseError> {
        self.total.fold(&self.group);
        self.group = Group::default();
        if self.total.overflows_numeric() {
            return Err(NumericParseError::Overflow);
        }
        Ok(())
    }
}

/// Converts the digits after a `0x`, `0o` or `0b` prefix to an exact decimal.
///
/// # Errors
/// Returns [`NumericParseError::InvalidSyntax`] for missing digits, misplaced underscores or
/// trailing text, and [`NumericParseError::Overflow`] above the `numeric` integer-digit limit.
pub(super) fn parse_integer(
    negative: bool,
    radix: Radix,
    text: &[u8],
) -> Result<Decimal, NumericParseError> {
    let mut cursor = Cursor::new(text);
    let mut scan = IntegerScan::new(radix);
    while let Some(byte) = cursor.peek() {
        if let Some(digit) = radix.digit_value(byte) {
            scan.push_digit(digit)?;
            cursor.bump();
        } else if byte == b'_' {
            cursor.skip_underscore(|next| radix.digit_value(*next).is_some())?;
        } else {
            break;
        }
    }
    if !scan.saw_digit {
        return Err(NumericParseError::InvalidSyntax);
    }
    scan.fold_group()?;
    if !cursor.is_empty() {
        return Err(NumericParseError::InvalidSyntax);
    }
    let digits = scan.total.to_digits();
    let exponent = i64::try_from(digits.len()).map_err(|_| NumericParseError::Overflow)?;
    Decimal::from_parts(negative, &digits, exponent)
}
