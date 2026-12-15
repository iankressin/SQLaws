use sqlws_ir::{Catalog, SqlType, VerificationBound};

use crate::error::{Result, SolverError};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Ranks {
    anchors: Vec<i64>,
    pub(super) highest: i64,
}

impl Ranks {
    pub(super) fn new(
        literals: &[String],
        catalog: &Catalog,
        bound: VerificationBound,
    ) -> Result<Self> {
        let columns = catalog
            .tables
            .values()
            .flat_map(|table| &table.columns)
            .filter(|col| col.ty == SqlType::Text)
            .count();
        let slots = columns.checked_mul(bound.get()).ok_or_else(too_many_ranks)?;
        Self::for_slots(literals, slots)
    }

    fn for_slots(literals: &[String], slots: usize) -> Result<Self> {
        let mut anchors = Vec::with_capacity(literals.len());
        let mut rank = 0_i64;
        let mut iter = literals.iter().peekable();
        while let Some(lower) = iter.next() {
            anchors.push(rank);
            let width = iter
                .peek()
                .and_then(|upper| finite_gap(lower, upper))
                .map_or(slots, |gap| slots.min(gap));
            rank = rank
                .checked_add(i64::try_from(width).map_err(|_| too_many_ranks())?)
                .ok_or_else(too_many_ranks)?;
            if iter.peek().is_some() {
                rank = rank.checked_add(1).ok_or_else(too_many_ranks)?;
            }
        }
        Ok(Self { anchors, highest: rank })
    }

    pub(super) fn at(&self, index: usize) -> Option<i64> {
        self.anchors.get(index).copied()
    }

    pub(super) fn decode(&self, id: i128, literals: &[String]) -> Option<String> {
        let rank = i64::try_from(id).ok()?;
        if rank > self.highest {
            return None;
        }
        let next = match self.anchors.binary_search(&rank) {
            Ok(index) => return literals.get(index).cloned(),
            Err(next) => next,
        };
        let prev = next.checked_sub(1)?;
        let offset = usize::try_from(rank.checked_sub(self.at(prev)?)?).ok()?;
        let lower = literals.get(prev)?;
        let upper = literals.get(next).map(String::as_str);
        if upper.and_then(|word| finite_gap(lower, word)).is_some() {
            return Some(format!("{lower}{}", "\u{1}".repeat(offset)));
        }
        let stem = match upper.and_then(|word| word.strip_prefix(lower)) {
            Some(tail) if tail < "t" => {
                let n = tail.bytes().take_while(|b| *b == 1).count();
                "\u{1}".repeat(n.saturating_add(1))
            }
            _ => String::new(),
        };
        let width = self.highest.to_string().len();
        Some(format!("{lower}{stem}s{offset:0width$}"))
    }
}

// PostgreSQL forbids NUL. In code point order the immediate successor of s is s followed
// by U+0001. Only a chain of these successors leaves a finite number of words in between.
fn finite_gap(lower: &str, upper: &str) -> Option<usize> {
    let tail = upper.strip_prefix(lower)?;
    if tail.bytes().all(|b| b == 1) { tail.len().checked_sub(1) } else { None }
}

fn too_many_ranks() -> SolverError {
    SolverError::invariant("text rank count exceeds the solver's integer ID range")
}

#[cfg(test)]
mod tests {
    use super::Ranks;

    #[test]
    fn text_order_round_trips_anchors_and_distinct_intermediate_values() {
        let words =
            ["", "\u{1}", "!", "a", "a\u{1}\u{1}\u{1}", "a\u{1}\u{1}\u{1}!", "a0", "é", "😀"]
                .map(str::to_owned);
        let ranks = Ranks::for_slots(&words, 29).unwrap();
        let decoded = (0..=ranks.highest)
            .map(|i| ranks.decode(i.into(), &words).unwrap())
            .collect::<Vec<_>>();
        assert!(decoded.is_sorted_by(|a, b| a < b));
        assert!(decoded.iter().all(|s| !s.contains('\0')));
        for (index, word) in words.iter().enumerate() {
            let id = ranks.at(index).unwrap();
            assert_eq!(ranks.decode(id.into(), &words).as_ref(), Some(word));
        }
        assert_eq!(decoded.iter().filter(|s| s.as_str() > "é" && s.as_str() < "😀").count(), 29);
        assert_eq!(ranks.at(1), Some(1));
        assert_eq!(ranks.at(4).unwrap() - ranks.at(3).unwrap(), 3);
        assert_eq!(ranks.decode(-1, &words), None);
        assert_eq!(ranks.decode(i128::from(ranks.highest) + 1, &words), None);
    }
}
