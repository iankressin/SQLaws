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
mod tests;
