use rungbot_backtest::History;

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
