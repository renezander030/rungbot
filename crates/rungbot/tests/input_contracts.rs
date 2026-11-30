//! Invalid local input fails before a report or derived cache is written.
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rungbot-inputs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(dir.join("cache/candles")).unwrap();
        let fixture = Self(dir);
        fixture.write(
            "config.yaml",
            "coins:\n  AAA:\n    venue: binance\n    pair: AAAUSD\n    entry: 100\n",
        );
        fixture.write(
            "book.json",
            r#"{"held":{"AAA":1},"stable":{"binance":100},"min_notional":{"AAA":1}}"#,
        );
        fixture.write(
            "history.json",
            r#"{"AAA":[[0,100],[86400,101],[172800,102],[259200,103]]}"#,
        );
        fixture.write("study.json", r#"{"btc_source":"binance:AAAUSD"}"#);
        fixture
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rungbot"));
        command
            .env_clear()
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env("RUNGBOT_OFFLINE", "1")
            .args(args);
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        command.output().unwrap()
    }

    fn check(&self) -> Output {
        self.run(&["check", "--config", "config.yaml", "--state", "state.json"])
    }

    fn window(&self, extra: &[&str]) -> Output {
        let mut args = vec![
            "backtest",
            "window",
            "--config",
            "config.yaml",
            "--book",
            "book.json",
            "--history",
            "history.json",
            "--cache-dir",
            "cache",
        ];
        args.extend_from_slice(extra);
        self.run(&args)
    }

    fn replay(&self) -> Output {
        self.run(&[
            "backtest",
            "replay",
            "btc-confirm",
            "--study",
            "study.json",
            "--cache-dir",
            "cache",
            "--out",
            "out",
        ])
    }

    fn assert_error(&self, out: Output, code: i32, message: &str) {
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(code), "{stderr}");
        assert!(stderr.contains(message), "{stderr}");
        assert!(!stderr.contains("panicked"), "{stderr}");
        assert!(!self.0.join("out").exists());
        assert!(!self.0.join("cache/bt-book.json").exists());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn replay_refuses_malformed_candle_caches_without_panicking() {
    for raw in [
        r#"[["2020-01-01",100]]"#,
        "{}",
        "[]",
        r#"[["bad",100,101,99,100]]"#,
        r#"[["2020-02-30",100,101,99,100]]"#,
        r#"[["2020-01-01",100,99,101,100]]"#,
        r#"[["2020-01-01",100,101,99,NaN]]"#,
    ] {
        let fixture = Fixture::new();
        fixture.write("cache/candles/binance_AAAUSD.json", raw);
        fixture.assert_error(fixture.replay(), 1, "candle cache binance:AAAUSD");
    }
    for length in [20, 400] {
        let fixture = Fixture::new();
        let rows: Vec<_> = (0..length)
            .map(|day| {
                serde_json::json!([
                    rungbot_backtest::replay::data::day_str(18_000 + day),
                    100,
                    101,
                    99,
                    100
                ])
            })
            .collect();
        fixture.write(
            "cache/candles/binance_AAAUSD.json",
            &serde_json::to_string(&rows).unwrap(),
        );
        let out = fixture.replay();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let doc: serde_json::Value = serde_json::from_slice(
            &std::fs::read(fixture.0.join("out/replay_nobreadth.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(doc["n_events"], 0);
        assert_eq!(doc["n_complete90"], 0);
        assert_eq!(doc["fill_prob"], serde_json::json!({}));
        assert_eq!(doc["shape_stats"], serde_json::json!({}));
    }
    let fixture = Fixture::new();
    let rows: Vec<_> = (0..400)
        .map(|day| {
            serde_json::json!([
                rungbot_backtest::replay::data::day_str(18_000 + day),
                100 + day,
                101 + day,
                99 + day,
                100 + day
            ])
        })
        .collect();
    fixture.write(
        "cache/candles/binance_AAAUSD.json",
        &serde_json::to_string(&rows).unwrap(),
    );
    let out = fixture.replay();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(
        &std::fs::read(fixture.0.join("out/replay_nobreadth.json")).unwrap(),
    )
    .unwrap();
    assert!(doc["n_complete90"].as_u64().unwrap() > 0);
    assert!(!doc["shape_stats"].as_object().unwrap().is_empty());
}

#[test]
fn nonfinite_strategy_values_are_configuration_errors() {
    for value in ["NaN", "inf", "-inf"] {
        for key in [
            "min_trade_pct",
            "window_hours",
            "buy_floor_pct",
            "target_pct",
            "breaker_pct",
            "breaker_days",
            "trail_giveback_pct",
        ] {
            let fixture = Fixture::new();
            fixture.write("config.yaml", &format!("ladder:\n  {key}: {value}\ncoins:\n  AAA:\n    venue: binance\n    pair: AAAUSD\n    entry: 100\n"));
            fixture.assert_error(fixture.check(), 2, key);
        }
        let fixture = Fixture::new();
        fixture.write(
            "config.yaml",
            &format!("coins:\n  AAA:\n    venue: binance\n    pair: AAAUSD\n    entry: {value}\n"),
        );
        fixture.assert_error(fixture.check(), 2, "entry");
    }
}

#[test]
fn preflight_refuses_an_object_the_state_loader_cannot_read() {
    for state in [
        r#"{"version":1,"coins":false}"#,
        r#"{"version":1,"coins":{"AAA":false}}"#,
        r#"{"AAA":false}"#,
        r#"{"version":999,"coins":{}}"#,
    ] {
        let fixture = Fixture::new();
        fixture.write("state.json", state);
        fixture.assert_error(fixture.check(), 1, "");
    }
    for state in ["{}", r#"{"version":1,"coins":{}}"#] {
        let fixture = Fixture::new();
        fixture.write("state.json", state);
        let output = fixture.check();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[test]
fn history_timestamps_are_exact_whole_seconds() {
    for history in [
        r#"{"AAA":[[0.5,100],[86400.5,101]]}"#,
        r#"{"AAA":[[NaN,100],[86400,101]]}"#,
        r#"{"AAA":[[0,100],[1e30,101]]}"#,
    ] {
        let fixture = Fixture::new();
        fixture.write("history.json", history);
        fixture.assert_error(fixture.window(&[]), 1, "timestamp");
    }
}

#[test]
fn backtest_book_refuses_wrong_shapes_and_invalid_numeric_domains() {
    for book in [
        "[]",
        r#"{"held":5}"#,
        r#"{"held":{"AAA":-1}}"#,
        r#"{"stable":{"binance":NaN}}"#,
        r#"{"min_notional":{"AAA":-1}}"#,
        r#"{"counts":{"binance":0.5}}"#,
        r#"{"counts":{"binance":0}}"#,
    ] {
        let fixture = Fixture::new();
        fixture.write("book.json", book);
        fixture.assert_error(fixture.window(&[]), 1, "book");
    }
}

#[test]
fn scalar_configuration_sections_are_refused_instead_of_ignored() {
    for key in [
        "ladder",
        "regime",
        "research",
        "notify",
        "backtest",
        "sellpolicy",
    ] {
        let fixture = Fixture::new();
        let config = format!(
            "{key}: 1\ncoins:\n  AAA:\n    venue: binance\n    pair: AAAUSD\n    entry: 100\n"
        );
        fixture.write("config.yaml", &config);
        fixture.assert_error(fixture.check(), 2, key);
    }
    for section in [
        "ladder: null",
        "regime: null",
        "research: null",
        "notify: null",
        "backtest: null",
        "sellpolicy: null",
        "sellpolicy: off",
        "ladder:",
    ] {
        let fixture = Fixture::new();
        fixture.write(
            "config.yaml",
            &format!(
                "{section}\ncoins:\n  AAA:\n    venue: binance\n    pair: AAAUSD\n    entry: 100\n"
            ),
        );
        let output = fixture.check();
        assert!(
            output.status.success(),
            "{section}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[test]
fn invalid_backtest_options_fail_before_replay_and_cache_writes() {
    for flags in [
        vec!["--days=NaN"],
        vec!["--days=0"],
        vec!["--days=-1"],
        vec!["--days=0.5"],
        vec!["--fee-pct=-1"],
        vec!["--fee-pct=100"],
        vec!["--fee-pct=NaN"],
        vec!["--bag=-1"],
        vec!["--max-order=-1"],
    ] {
        let fixture = Fixture::new();
        fixture.assert_error(fixture.window(&flags), 1, "--");
    }
    let fixture = Fixture::new();
    let output = fixture.window(&["--days=1", "--fee-pct=0", "--bag=0", "--max-order=0"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for (section, key) in [
        ("max_order_usd: -1", "max_order_usd"),
        ("windows: 1e100", "windows"),
    ] {
        let fixture = Fixture::new();
        fixture.write("config.yaml", &format!("backtest:\n  {section}\ncoins:\n  AAA:\n    venue: binance\n    pair: AAAUSD\n    entry: 100\n"));
        fixture.assert_error(fixture.check(), 2, key);
    }
    for windows in ["0", "-1", ""] {
        let fixture = Fixture::new();
        fixture.assert_error(
            fixture.run(&[
                "backtest",
                "monthly",
                "--config",
                "config.yaml",
                "--book",
                "book.json",
                "--history",
                "history.json",
                "--cache-dir",
                "cache",
                &format!("--windows={windows}"),
            ]),
            1,
            "windows",
        );
    }
}

#[test]
fn duplicate_yaml_keys_are_refused_at_the_input_line() {
    for config in ["coins:\n  AAA:\n    venue: binance\n    pair: AAAUSD\n    entry: 100\n    entry: 101\n", "coins:\n  AAA:\n    venue: binance\n    pair: AAAUSD\ncoins:\n  BBB:\n    venue: gate\n    pair: BBB_USD\n"] {
        let fixture = Fixture::new();
        fixture.write("config.yaml", config);
        fixture.assert_error(fixture.check(), 2, "duplicate key");
    }
}
