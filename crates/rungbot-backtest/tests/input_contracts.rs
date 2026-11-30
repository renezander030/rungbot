use rungbot_backtest::History;

#[test]
fn book_counts_preserve_positive_integers_and_refuse_other_domains() {
    use rungbot_backtest::Book;
    for count in [1_i64, 9_007_199_254_740_993, i64::MAX] {
        let text = format!(r#"{{"counts":{{"AAA":{count}}}}}"#);
        assert_eq!(
            Book::parse(&text).unwrap().counts,
            vec![("AAA".into(), count)]
        );
    }
    assert_eq!(
        Book::parse(r#"{"counts":{"AAA":2.0}}"#).unwrap().counts,
        vec![("AAA".into(), 2)]
    );
    for invalid in ["0", "-1", "0.5", "1e100", "true", "null"] {
        assert!(Book::parse(&format!(r#"{{"counts":{{"AAA":{invalid}}}}}"#)).is_err());
    }
    assert!(Book::parse(r#"{"held":{"AAA":0},"stable":{},"min_notional":{}}"#).is_ok());
}

#[test]
fn integer_timestamps_preserve_their_exact_value() {
    for start in [9_007_199_254_740_993_i64, i64::MAX - 1, i64::MIN] {
        let text = format!(r#"{{"AAA":[[{start},100],[{},101]]}}"#, start + 1);
        let history = History::parse(&text).expect("distinct exact integers remain valid");
        assert_eq!(history.0[0].1, vec![(start, 100.0), (start + 1, 101.0)]);
    }
}

#[test]
fn history_diagnostics_accept_the_full_timestamp_range() {
    let text = format!(r#"{{"AAA":[[{},100],[{},101]]}}"#, i64::MIN, i64::MAX);
    let history = History::parse(&text).unwrap();
    assert!(history.gaps().is_empty());
    assert!(history.crowded().is_empty());
    assert!(history.ends_early().is_empty());
}
