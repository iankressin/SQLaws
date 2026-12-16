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
fn text_patterns_keep_case_variants_and_ordered_triples_and_never_truncate_a_domain() {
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
    assert_eq!(representatives(vec![like("_")], MAX_WORDS + 1), Err(SolverError::PatternLimit));
    let too_long = like(&"_".repeat(1025));
    assert_eq!(representatives(vec![too_long], 1), Err(SolverError::PatternLimit));
    let wide = ('!'..=char::MAX)
        .take(2049)
        .map(|letter| TextPattern::literal(&letter.to_string()))
        .collect();
    assert_eq!(representatives(wide, 1), Err(SolverError::PatternLimit));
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

fn sequences(words: &[String], patterns: &[TextPattern]) -> BTreeSet<Vec<Vec<bool>>> {
    let mut seen = BTreeSet::from([Vec::new()]);
    for word in words {
        let label = patterns.iter().map(|pattern| pattern.matches(word)).collect::<Vec<_>>();
        let new = seen
            .iter()
            .filter(|sequence| sequence.len() < 3)
            .map(|prefix| [prefix.as_slice(), std::slice::from_ref(&label)].concat())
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
