use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{BinaryOp, TextPattern};

use crate::error::{Result, SolverError};

use super::automaton::{Alphabet, Automaton, Completions, Matches, State};

const MAX_WORDS: usize = 65_536;
const MAX_DEPTH: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PatternRanks {
    pub(super) highest: i64,
    ranges: BTreeMap<(BinaryOp, i64), Vec<(i64, i64)>>,
}

impl PatternRanks {
    pub(super) fn build(
        literals: &BTreeSet<String>,
        sources: &BTreeSet<(BinaryOp, String)>,
        slots: usize,
    ) -> Result<(Vec<String>, Self)> {
        let count = slots.checked_add(literals.len()).ok_or(SolverError::PatternLimit)?;
        let mut patterns = Vec::new();
        for (op, source) in sources {
            let pattern = op
                .pattern_case()
                .and_then(|case| TextPattern::parse(case, source))
                .ok_or_else(|| SolverError::invariant("invalid pattern after validation"))?;
            patterns.push(pattern);
        }
        let rules = patterns
            .iter()
            .cloned()
            .chain(literals.iter().map(|s| TextPattern::literal(s)))
            .collect();
        let words = representatives(rules, count)?;
        let mut ranges = BTreeMap::new();
        for ((op, source), pattern) in sources.iter().zip(&patterns) {
            let id = words
                .binary_search(source)
                .map_err(|_| SolverError::invariant("missing text pattern literal"))?;
            ranges.insert((*op, rank(id)?), matching_ranges(&words, pattern)?);
        }
        let highest = rank(words.len())? - 1;
        Ok((words, Self { highest, ranges }))
    }

    pub(super) fn matching(&self, op: BinaryOp, id: i64) -> Option<&[(i64, i64)]> {
        self.ranges.get(&(op, id)).map(Vec::as_slice)
    }
}

fn rank(index: usize) -> Result<i64> {
    i64::try_from(index).map_err(|_| SolverError::PatternLimit)
}

fn matching_ranges(words: &[String], pattern: &TextPattern) -> Result<Vec<(i64, i64)>> {
    let mut ranges = Vec::new();
    let mut start = None;
    for (index, word) in words.iter().enumerate() {
        if pattern.matches(word) {
            start.get_or_insert(rank(index)?);
        } else if let Some(first) = start.take() {
            ranges.push((first, rank(index)? - 1));
        }
    }
    if let Some(first) = start {
        ranges.push((first, rank(words.len())? - 1));
    }
    Ok(ranges)
}

fn representatives(patterns: Vec<TextPattern>, count: usize) -> Result<Vec<String>> {
    if count > MAX_WORDS {
        return Err(SolverError::PatternLimit);
    }
    let alphabet = Alphabet::new(&patterns, count)?;
    let mut machine = Automaton::new(patterns, alphabet.representatives.clone());
    let mut pool = Pool { count, words: Vec::new(), costs: BTreeMap::new() };
    let start = machine.start();
    pool.visit(&mut machine, &alphabet, &start, "")?;
    Ok(pool.words)
}

struct Pool {
    count: usize,
    words: Vec<String>,
    costs: BTreeMap<Matches, usize>,
}

impl Pool {
    fn visit(
        &mut self,
        machine: &mut Automaton,
        alphabet: &Alphabet,
        state: &State,
        prefix: &str,
    ) -> Result<()> {
        if prefix.len() > MAX_DEPTH {
            return Err(SolverError::PatternLimit);
        }
        let completions = machine.completions(state)?;
        if !self.needed(&completions) {
            return Ok(());
        }
        let first = alphabet.fresh.first().copied().ok_or(SolverError::PatternLimit)?;
        let next = machine.advance(state, first);
        let fresh = machine.completions(&next)?;
        if completions.keys().eq(fresh.keys()) {
            return self.blocks(prefix, &alphabet.fresh, &fresh);
        }
        self.offer(&machine.matches(state), prefix.to_owned())?;
        for group in &alphabet.groups {
            if group.len() == self.count {
                let letter = group.first().copied().ok_or(SolverError::PatternLimit)?;
                let child = machine.advance(state, letter);
                self.blocks(prefix, group, machine.completions(&child)?.as_ref())?;
                continue;
            }
            for &letter in group {
                let child = machine.advance(state, letter);
                self.visit(machine, alphabet, &child, &format!("{prefix}{letter}"))?;
            }
        }
        Ok(())
    }

    fn needed(&self, completions: &Completions) -> bool {
        completions.keys().any(|label| self.costs.get(label).copied().unwrap_or(1) <= self.count)
    }

    fn blocks(&mut self, prefix: &str, letters: &[char], completions: &Completions) -> Result<()> {
        let mut endings = completions.iter().collect::<Vec<_>>();
        endings.sort_unstable_by_key(|(_, word)| *word);
        for letter in letters {
            if !self.needed(completions) {
                break;
            }
            for (label, word) in &endings {
                self.offer(label, format!("{prefix}{letter}{word}"))?;
            }
        }
        Ok(())
    }

    fn offer(&mut self, label: &Matches, word: String) -> Result<()> {
        let cost = self.costs.get(label).copied().unwrap_or(1);
        if cost > self.count {
            return Ok(());
        }
        if self.words.len() >= MAX_WORDS {
            return Err(SolverError::PatternLimit);
        }
        self.words.push(word);
        for next in self.costs.values_mut() {
            *next = (*next).min(cost + 1);
        }
        self.costs.insert(label.clone(), cost + 1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use sqlws_ir::{PatternCase, TextPattern};

    use super::{MAX_WORDS, SolverError, representatives};

    fn ilike(source: &str) -> TextPattern {
        TextPattern::parse(PatternCase::Insensitive, source).unwrap()
    }

    fn like(source: &str) -> TextPattern {
        TextPattern::parse(PatternCase::Sensitive, source).unwrap()
    }

    #[test]
    fn text_patterns_keep_exactly_the_available_case_variants_in_small_sets() {
        for (pattern, expected) in [("a", 2), ("k", 3), ("jfk", 12), ("", 1)] {
            let rule = ilike(pattern);
            let words = representatives(vec![rule.clone()], 13).unwrap();
            assert!(words.is_sorted_by(|a, b| a < b));
            let count = words.iter().filter(|word| rule.matches(word)).count();
            assert_eq!(count, expected, "{pattern:?}");
        }
        let long = ilike("computer science");
        let words = representatives(vec![long.clone()], 20).unwrap();
        assert!(words.iter().filter(|s| long.matches(s)).count() >= 20);
        assert!(words.len() < 1000);
    }

    #[test]
    fn text_patterns_can_match_in_a_long_list_of_literals() {
        let literals = ('A'..='z').take(50).map(|c| c.to_string().repeat(10)).collect::<Vec<_>>();
        let mut rules = vec![like("%a%")];
        rules.extend(literals.iter().map(|word| TextPattern::literal(word)));
        let words = representatives(rules, literals.len() + 1).unwrap();
        for word in literals {
            assert!(words.binary_search(&word).is_ok());
        }
    }

    #[test]
    fn text_patterns_stop_before_truncating_a_domain() {
        assert_eq!(representatives(vec![like("_")], MAX_WORDS + 1), Err(SolverError::PatternLimit));
        let long = like(&"_".repeat(1025));
        assert_eq!(representatives(vec![long], 1), Err(SolverError::PatternLimit));
        let wide = ('!'..=char::MAX)
            .take(2049)
            .map(|letter| TextPattern::literal(&letter.to_string()))
            .collect();
        assert_eq!(representatives(wide, 1), Err(SolverError::PatternLimit));
    }

    fn sequences(words: &[String], patterns: &[TextPattern]) -> BTreeSet<Vec<Vec<bool>>> {
        let mut seen = BTreeSet::from([Vec::new()]);
        for word in words {
            let label = patterns.iter().map(|pattern| pattern.matches(word)).collect::<Vec<_>>();
            let new = seen
                .iter()
                .filter(|sequence| sequence.len() < 3)
                .map(|prefix| {
                    let mut extended = prefix.clone();
                    extended.push(label.clone());
                    extended
                })
                .collect::<Vec<_>>();
            seen.extend(new);
        }
        seen
    }

    fn short_words() -> Vec<String> {
        let mut all = BTreeSet::from([String::new()]);
        for _ in 0..4 {
            let next = all
                .iter()
                .flat_map(|s| ['\u{1}', 'A', 'a', 'b'].map(|c| format!("{s}{c}")))
                .collect::<Vec<_>>();
            all.extend(next);
        }
        all.into_iter().collect()
    }

    #[test]
    fn text_patterns_represent_every_ordered_triple_from_a_small_alphabet() {
        let actual = short_words();
        let starts = [like("a%"), ilike("_a"), like("%b%"), ilike("%a_b%"), like("_%_b")];
        let ends = [like("b%"), like("a_"), ilike("%A%"), like("%_a%"), like("____")];
        for first in starts {
            for last in &ends {
                let patterns = vec![first.clone(), last.clone(), TextPattern::literal("a\u{1}")];
                let words = representatives(patterns.clone(), 3).unwrap();
                assert!(words.is_sorted_by(|a, b| a < b));
                let possible = sequences(&actual, &patterns);
                let represented = sequences(&words, &patterns);
                assert!(possible.is_subset(&represented), "{patterns:?}");
            }
        }
    }
}
