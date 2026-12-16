use super::Ranks;

#[test]
fn text_order_round_trips_anchors_and_distinct_intermediate_values() {
    let words = ["", "\u{1}", "!", "a", "a\u{1}\u{1}\u{1}", "a\u{1}\u{1}\u{1}!", "a0", "é", "😀"]
        .map(str::to_owned);
    let ranks = Ranks::for_slots(&words, 29).unwrap();
    let decoded =
        (0..=ranks.highest).map(|i| ranks.decode(i.into(), &words).unwrap()).collect::<Vec<_>>();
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
