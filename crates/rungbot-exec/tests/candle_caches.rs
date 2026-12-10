//! The fill-odds and dashboard readers refuse a malformed candle cache before any
//! calculation, naming the file and the first fault; a valid cache reads as before.
//! Synthetic fixtures only: a made-up coin `AAA` with invented prices.
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use rungbot_exec::dashboard::{scenarios, DashConfig};
use rungbot_exec::deploy::fillodds;
use rungbot_exec::run::config::RunConfig;

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rungbot-candle-caches-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn cache(&self, text: &str) -> PathBuf {
        let p = self.0.join("binance_AAAUSDT.json");
        std::fs::write(&p, text).unwrap();
        p
    }

    fn dash(&self) -> DashConfig {
        let text = "watchlist:\n  AAA: aaa\nrouting:\n  AAA: binance AAAUSDT USDT\n";
        let cfg = RunConfig::from_yaml(text, &|_| None).unwrap();
        let mut d = DashConfig::from_run_env(&cfg, &|_| None).unwrap();
        d.scenarios.replay_cache = self.0.clone();
        d
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Every malformed kind with the fault it must be refused for.
const MALFORMED: [(&str, &str); 12] = [
    (r#"{"rows": []}"#, "expected a list of candle rows"),
    ("[]", "no candle rows"),
    (
        r#"[["2020-01-01",10,12,9,11], 7]"#,
        "row 2: a candle row must be a list",
    ),
    (
        r#"[["2020-01-01",10,12,9]]"#,
        "row 1: incomplete candle row",
    ),
    (r#"[[null,10,12,9,11]]"#, "row 1: date must be YYYY-MM-DD"),
    (
        r#"[["2020-02-30",10,12,9,11]]"#,
        "row 1: date must be a valid YYYY-MM-DD",
    ),
    (
        r#"[["2020-01-02",10,12,9,11],["2020-01-01",10,12,9,11]]"#,
        "row 2: dates must rise in time",
    ),
    (
        r#"[["2020-01-01",10,12,9,11],["2020-01-01",10,12,9,11]]"#,
        "row 2: duplicate date",
    ),
    (
        r#"[["2020-01-01",10,"x",9,11]]"#,
        "row 1: prices must be numbers",
    ),
    (
        r#"[["2020-01-01",10,12,null,11]]"#,
        "row 1: prices must be numbers",
    ),
    (
        r#"[["2020-01-01",10,12,9,"inf"]]"#,
        "row 1: prices must be finite and positive",
    ),
    (
        r#"[["2020-01-01",10,9,12,11]]"#,
        "row 1: OHLC extremes do not contain open and close",
    ),
];

#[test]
fn fill_odds_refuses_each_malformed_cache_naming_file_and_fault() {
    for (raw, fault) in MALFORMED {
        let dir = Dir::new();
        let p = dir.cache(raw);
        let err = fillodds::load_series(&dir.0, "AAA").unwrap_err();
        assert!(err.contains(&p.display().to_string()), "{raw}: {err}");
        assert!(err.ends_with(fault), "{raw}: {err}");
    }
}

#[test]
fn dashboard_refuses_each_malformed_cache_naming_file_and_fault() {
    for (raw, fault) in MALFORMED {
        let dir = Dir::new();
        let p = dir.cache(raw);
        let err = scenarios::load_series(&dir.dash(), "AAA").unwrap_err();
        assert!(err.contains(&p.display().to_string()), "{raw}: {err}");
        assert!(err.ends_with(fault), "{raw}: {err}");
    }
}

#[test]
fn a_valid_cache_reads_as_before() {
    let dir = Dir::new();
    dir.cache(r#"[["2020-01-01",10,12,9,11,500],["2020-01-02","11","13","10","12",0]]"#);
    let days = fillodds::load_series(&dir.0, "AAA").unwrap();
    assert_eq!(days.len(), 2);
    assert_eq!(days[0].0, serde_json::json!("2020-01-01"));
    assert_eq!((days[0].1, days[0].2, days[0].3), (12.0, 9.0, 11.0));
    assert_eq!((days[1].1, days[1].2, days[1].3), (13.0, 10.0, 12.0));

    let s = scenarios::load_series(&dir.dash(), "AAA").unwrap();
    assert_eq!(s.days, vec![18_262, 18_263]);
    assert_eq!(s.low, vec![9.0, 10.0]);
    assert_eq!(s.close, vec![11.0, 12.0]);

    // an `ohlc` source may still hold a `[date, price]` row
    dir.cache(r#"[["2020-01-01",10],["2020-01-02",10,12,9,11]]"#);
    let s = scenarios::load_series(&dir.dash(), "AAA").unwrap();
    assert_eq!(s.low, vec![10.0, 9.0]);

    // no cache at all is still an empty history, not an error
    let empty = Dir::new();
    assert!(fillodds::load_series(&empty.0, "AAA").unwrap().is_empty());
}
