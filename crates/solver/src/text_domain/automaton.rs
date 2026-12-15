use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use sqlws_ir::{PatternState, TextPattern};

use crate::error::{Result, SolverError};

pub(super) type State = Vec<PatternState>;
pub(super) type Matches = Vec<bool>;
pub(super) type Completions = BTreeMap<Matches, String>;

const MAX_VISITS: usize = 65_536;
const MAX_STATE_CELLS: usize = 1_048_576;
const MAX_TRANSITIONS: usize = 4_194_304;
const MAX_SUFFIX_BYTES: usize = 1024;

pub(super) struct Automaton {
    patterns: Vec<TextPattern>,
    alphabet: Vec<char>,
    cache: BTreeMap<State, Rc<Completions>>,
    visits: usize,
    transitions: usize,
}

impl Automaton {
    pub(super) fn new(patterns: Vec<TextPattern>, alphabet: Vec<char>) -> Self {
        Self { patterns, alphabet, cache: BTreeMap::new(), visits: 0, transitions: 0 }
    }

    pub(super) fn start(&self) -> State {
        self.patterns.iter().map(TextPattern::start).collect()
    }

    pub(super) fn advance(&self, state: &State, letter: char) -> State {
        self.patterns.iter().zip(state).map(|(p, cursor)| p.advance(cursor, letter)).collect()
    }

    pub(super) fn matches(&self, state: &State) -> Matches {
        self.patterns.iter().zip(state).map(|(p, cursor)| p.accepts(cursor)).collect()
    }

    pub(super) fn completions(&mut self, start: &State) -> Result<Rc<Completions>> {
        if let Some(cached) = self.cache.get(start) {
            return Ok(Rc::clone(cached));
        }
        let mut examples = BTreeMap::new();
        let mut seen = BTreeSet::from([start.clone()]);
        let mut queue = VecDeque::from([(start.clone(), String::new())]);
        while let Some((state, word)) = queue.pop_front() {
            self.visits += 1;
            let active = state.iter().map(PatternState::active_positions).sum::<usize>();
            let steps = active.saturating_mul(self.alphabet.len());
            self.transitions = self.transitions.saturating_add(steps);
            if self.visits > MAX_VISITS
                || self.transitions > MAX_TRANSITIONS
                || word.len() > MAX_SUFFIX_BYTES
            {
                return Err(SolverError::PatternLimit);
            }
            self.enqueue(&state, &word, &mut seen, &mut queue)?;
            examples.entry(self.matches(&state)).or_insert(word);
        }
        let result = Rc::new(examples);
        self.cache.insert(start.clone(), Rc::clone(&result));
        Ok(result)
    }

    fn enqueue(
        &self,
        state: &State,
        word: &str,
        seen: &mut BTreeSet<State>,
        queue: &mut VecDeque<(State, String)>,
    ) -> Result<()> {
        for &letter in &self.alphabet {
            let next = self.advance(state, letter);
            if !seen.insert(next.clone()) {
                continue;
            }
            queue.push_back((next, format!("{word}{letter}")));
            let cells = (self.visits + queue.len()).saturating_mul(self.patterns.len());
            if cells > MAX_STATE_CELLS {
                return Err(SolverError::PatternLimit);
            }
        }
        Ok(())
    }
}

pub(super) struct Alphabet {
    pub(super) groups: Vec<Vec<char>>,
    pub(super) fresh: Vec<char>,
    pub(super) representatives: Vec<char>,
}

impl Alphabet {
    pub(super) fn new(patterns: &[TextPattern], count: usize) -> Result<Self> {
        let special =
            patterns.iter().flat_map(TextPattern::distinguished_letters).collect::<BTreeSet<_>>();
        let fresh =
            ('!'..=char::MAX).filter(|c| !special.contains(c)).take(count).collect::<Vec<_>>();
        if fresh.len() != count {
            return Err(SolverError::PatternLimit);
        }
        let first = fresh.first().copied().ok_or(SolverError::PatternLimit)?;
        let representatives = std::iter::once(first).chain(special.iter().copied()).collect();
        let mut groups = Vec::new();
        let mut prev = '\0';
        for c in special {
            let gap = (prev..c).skip(1).take(count).collect::<Vec<_>>();
            if !gap.is_empty() {
                groups.push(gap);
            }
            groups.push(vec![c]);
            prev = c;
        }
        let last = (prev..=char::MAX).skip(1).take(count).collect::<Vec<_>>();
        if !last.is_empty() {
            groups.push(last);
        }
        Ok(Self { groups, fresh, representatives })
    }
}
