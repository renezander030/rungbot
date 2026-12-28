//! Malformed arguments and configuration stop at the public process interface.
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rungbot-validation-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let f = Self(dir);
        f.config("");
        f
    }

    fn config(&self, prefix: &str) {
        std::fs::write(
            self.0.join("config.yaml"),
            format!("{prefix}coins:\n  AAA:\n    venue: binance\n    pair: AAAUSD\n"),
        )
        .unwrap();
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rungbot"));
        cmd.env_clear()
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env("RUNGBOT_OFFLINE", "1")
            .envs(env.iter().copied())
            .args(args);
        if let Some(root) = std::env::var_os("SystemRoot") {
            cmd.env("SystemRoot", root);
        }
        cmd.output().unwrap()
    }

    fn check(&self, env: &[(&str, &str)]) -> Output {
        self.run(&["check", "--config", "config.yaml"], env)
    }

    fn research(&self) -> Output {
        self.run(
            &["research", "theses", "--example", "--config", "config.yaml"],
            &[],
        )
    }

    fn refused(&self, output: Output, code: i32, message: &str) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{stderr}");
        assert!(stderr.contains(message), "{stderr}");
        assert!(!stderr.contains("panicked"), "{stderr}");
        assert!(!self.0.join("state.json").exists());
        assert!(!self.0.join(".local/state/rungbot").exists());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_email_section_must_be_a_mapping() {
    let f = Fixture::new();
    for spec in ["email: typo", "email: []"] {
        f.config(&format!("notify:\n  {spec}\n"));
        f.refused(f.check(&[]), 2, "must be a mapping");
    }
}

/// An old config keeps running whatever its Telegram block holds: one warning line names
/// the key, and says so when no other channel is set.
#[test]
fn an_old_telegram_config_runs_with_one_warning() {
    let f = Fixture::new();
    std::fs::write(f.0.join("p.json"), "{\"AAA\": {\"price\": 1.0}}").unwrap();
    let plan = |notify: &str| {
        f.config(&format!("notify:\n{notify}"));
        let out = f.run(
            &[
                "plan",
                "--notify",
                "--prices",
                "p.json",
                "--config",
                "config.yaml",
                "--state",
                "s.json",
            ],
            &[("RESEND_API_KEY", "k")],
        );
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{notify}: {stderr}");
        let named: Vec<&str> = stderr
            .lines()
            .filter(|l| l.contains("no longer used"))
            .collect();
        assert_eq!(named.len(), 1, "{stderr}");
        named[0].to_string()
    };
    for (key, block) in [
        (
            "notify.telegram",
            "  telegram:\n    chat_id: 42\n    quiet_hours: bad\n",
        ),
        ("notify.telegram", "  telegram: typo\n"),
        ("notify.telegram_chat_id", "  telegram_chat_id: \"42\"\n"),
    ] {
        let only = plan(block);
        assert!(only.contains(&format!("`{key}`")), "{only}");
        assert!(only.contains("no alert channel is set"), "{only}");
        for other in [
            "  webhook_url: http://127.0.0.1:9/x\n",
            "  email:\n    from: a@example.com\n    to: b@example.com\n",
        ] {
            let line = plan(&format!("{other}{block}"));
            assert!(!line.contains("no alert channel"), "{line}");
            assert_eq!(
                line.contains("`watch btc` and `watch divergence` need `notify.email`"),
                !other.contains("email"),
                "{line}"
            );
        }
    }
    let out = f.check(&[("RESEND_API_KEY", "k")]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("no longer used"));
}

#[test]
fn numeric_lists_refuse_empty_elements() {
    let f = Fixture::new();
    for (section, key) in [("backtest", "windows"), ("sellpolicy", "tranches")] {
        for value in ["28,,90", ",28", "28,", "'28, ,90'", "''", "','"] {
            f.config(&format!("{section}:\n  {key}: {value}\n"));
            f.refused(f.check(&[]), 2, &format!("{section}.{key}"));
        }
        for value in ["28,90", "'28, 90'", "28", "null"] {
            f.config(&format!("{section}:\n  {key}: {value}\n"));
            assert!(f.check(&[]).status.success());
        }
    }
}

#[test]
fn backtest_boolean_refuses_malformed_values() {
    let f = Fixture::new();
    for value in ["flase", "2", "[]", "{}", "null", "''"] {
        f.config(&format!("backtest:\n  percoin: {value}\n"));
        f.refused(f.check(&[]), 2, "backtest.percoin");
    }
    for value in [
        "true", "false", "on", "off", "yes", "no", "1", "0", "' y '", "' n '",
    ] {
        f.config(&format!("backtest:\n  percoin: {value}\n"));
        assert!(f.check(&[]).status.success());
    }
}

#[test]
fn backtest_windows_refuse_unsupported_shapes() {
    let f = Fixture::new();
    for spec in ["windows: []", "windows: {}", "windows:\n    unexpected: 1"] {
        f.config(&format!("backtest:\n  {spec}\n"));
        f.refused(f.check(&[]), 2, "backtest.windows");
    }
    for value in ["null", "28,90,180", "28"] {
        f.config(&format!("backtest:\n  windows: {value}\n"));
        assert!(f.check(&[]).status.success());
    }
}

#[test]
fn watcher_environment_counts_preserve_integer_domains() {
    let f = Fixture::new();
    for key in [
        "REGIME_HIST_DAYS",
        "REGIME_CONFIRM_DAYS",
        "ZONE_ALT_RUN_TRIPWIRE",
    ] {
        for value in ["1.5", "1e100", "-1e100"] {
            f.refused(f.check(&[(key, value)]), 2, key);
        }
        for value in ["0", "1", "1.0", "  "] {
            assert!(f.check(&[(key, value)]).status.success());
        }
    }
    f.refused(
        f.check(&[("REGIME_HIST_DAYS", "-1")]),
        2,
        "REGIME_HIST_DAYS",
    );
    assert!(f
        .check(&[
            ("REGIME_CONFIRM_DAYS", "-1"),
            ("ZONE_ALT_RUN_TRIPWIRE", "-1")
        ])
        .status
        .success());
    assert!(f.check(&[("REGIME_TTL_H", "0.5")]).status.success());
}

#[test]
fn watcher_environment_numbers_must_be_finite() {
    let f = Fixture::new();
    for key in [
        "REGIME_TTL_H",
        "REGIME_HIST_TTL_H",
        "REGIME_HIST_DAYS",
        "REGIME_CONFIRM_DAYS",
        "BTC_ALERT_USD",
        "BTC_WARN_USD",
        "ZONE_STALE_DAYS",
        "ZONE_STALE_EXTRA_PP",
        "DEPLOY_MIN_USD",
        "ZONE_ALT_RUN_TRIPWIRE",
        "ZONE_BOOK_STALE_S",
        "DRIFT_BAND_PCT",
        "FLOOR_MARGIN_PCT",
        "MIN_DAYS",
    ] {
        for value in ["NaN", "inf", "-inf"] {
            f.refused(f.check(&[(key, value)]), 2, key);
        }
        assert!(f.check(&[(key, "1")]).status.success());
        assert!(f.check(&[(key, "  ")]).status.success());
    }
}

#[test]
fn watcher_configuration_counts_preserve_integer_domains() {
    let f = Fixture::new();
    for (section, key) in [
        ("regime", "hist_days"),
        ("regime", "confirm_days"),
        ("zone", "alt_run_tripwire"),
    ] {
        for value in ["1.5", "1e100", "-1e100"] {
            f.config(&format!("watch:\n  {section}:\n    {key}: {value}\n"));
            f.refused(f.check(&[]), 2, &format!("watch.{section}.{key}"));
        }
        f.config(&format!("watch:\n  {section}:\n    {key}: 0\n"));
        assert!(f.check(&[]).status.success());
    }
    f.config("watch:\n  regime:\n    hist_days: -1\n");
    f.refused(f.check(&[]), 2, "watch.regime.hist_days");
    f.config("watch:\n  regime:\n    hist_days: 420\n    confirm_days: -1\n  zone:\n    alt_run_tripwire: -1\n");
    assert!(f.check(&[]).status.success());
}

#[test]
fn research_single_step_commands_refuse_extra_positionals() {
    let f = Fixture::new();
    for stage in ["theses", "report", "oppscan"] {
        f.refused(
            f.run(
                &["research", stage, "stray", "--config", "config.yaml"],
                &[],
            ),
            2,
            "unexpected argument",
        );
    }
    assert!(f.research().status.success());
}

#[test]
fn research_options_refuse_duplicate_assignments() {
    let f = Fixture::new();
    for extra in [
        vec!["--dir", "first", "--dir=second"],
        vec!["--today=2026-01-01", "--today", "2026-01-02"],
    ] {
        let mut args = vec!["research", "theses", "--example", "--config", "config.yaml"];
        args.extend(extra);
        f.refused(f.run(&args, &[]), 2, "specified more than once");
    }
    assert!(f
        .run(
            &[
                "research",
                "theses",
                "--example",
                "--example",
                "--config",
                "config.yaml"
            ],
            &[]
        )
        .status
        .success());
}

#[test]
fn research_options_refuse_missing_or_blank_values() {
    let f = Fixture::new();
    for extra in [
        vec!["--dir"],
        vec!["--dir="],
        vec!["--dir", "  "],
        vec!["--dir", "--example"],
        vec!["--today", "--example"],
    ] {
        let mut args = vec!["research", "theses", "--config", "config.yaml"];
        args.extend(extra);
        f.refused(f.run(&args, &[]), 2, "needs a value");
    }
    assert!(f.research().status.success());
}

#[test]
fn research_switches_refuse_attached_values() {
    let f = Fixture::new();
    for (stage, flag) in [
        ("theses", "--example=false"),
        ("report", "--commit=false"),
        ("report", "--refresh=0"),
        ("report", "--no-synth=no"),
        ("oppscan", "--json="),
    ] {
        f.refused(
            f.run(&["research", stage, flag, "--config", "config.yaml"], &[]),
            2,
            "does not take a value",
        );
    }
    assert!(f.research().status.success());
}

#[test]
fn switches_refuse_attached_values() {
    let f = Fixture::new();
    for flag in ["--save=false", "--force=0", "--notify=no", "--json="] {
        f.refused(
            f.run(&["check", "--config", "config.yaml", flag], &[]),
            1,
            "does not take a value",
        );
    }
    assert!(f
        .run(&["check", "--config", "config.yaml", "--json"], &[])
        .status
        .success());
}

#[test]
fn valued_options_refuse_missing_or_blank_values() {
    let f = Fixture::new();
    for args in [
        vec!["check", "--config", "--json"],
        vec!["check", "--config="],
        vec!["check", "--config", "  "],
        vec!["check", "--state", "-H"],
    ] {
        f.refused(f.run(&args, &[]), 1, "needs a value");
    }
    assert!(f.check(&[]).status.success());
}

#[test]
fn valued_options_refuse_duplicate_assignments() {
    let f = Fixture::new();
    for args in [
        vec!["check", "--config", "config.yaml", "--config=config.yaml"],
        vec!["check", "--config=config.yaml", "--state=x", "--state", "y"],
    ] {
        f.refused(f.run(&args, &[]), 1, "specified more than once");
    }
    assert!(f
        .run(
            &["check", "--config", "config.yaml", "--json", "--json"],
            &[]
        )
        .status
        .success());
}

#[test]
fn research_config_option_requires_one_explicit_path() {
    let f = Fixture::new();
    for extra in [
        vec!["--config"],
        vec!["--config="],
        vec!["--config", "--help"],
        vec!["--config", "config.yaml", "--config=config.yaml"],
    ] {
        let mut args = vec!["research", "theses", "--example"];
        args.extend(extra);
        f.refused(f.run(&args, &[]), 2, "--config");
    }
    assert!(f.research().status.success());
}

#[test]
fn nested_watch_sections_require_mappings() {
    let f = Fixture::new();
    for section in ["regime", "btc", "zone", "divergence"] {
        for value in ["1", "false", "[]"] {
            f.config(&format!("watch:\n  {section}: {value}\n"));
            f.refused(f.check(&[]), 2, &format!("watch.{section}"));
        }
        f.config(&format!("watch:\n  {section}: null\n"));
        assert!(f.check(&[]).status.success());
    }
}

#[test]
fn research_pipeline_sections_require_mappings() {
    let f = Fixture::new();
    for section in ["llm", "search"] {
        for value in ["1", "false", "[]"] {
            f.config(&format!("research:\n  {section}: {value}\n"));
            f.refused(f.research(), 2, &format!("research.{section}"));
        }
        f.config(&format!("research:\n  {section}: null\n"));
        assert!(f.research().status.success());
    }
    f.config("research: 1\n");
    f.refused(f.research(), 2, "research");
}

#[test]
fn research_counts_are_nonnegative_representable_integers() {
    let f = Fixture::new();
    for key in ["min_rank", "max_rank", "limit"] {
        for value in ["-1", "0.5", "1e100"] {
            f.config(&format!("research:\n  {key}: {value}\n"));
            f.refused(f.check(&[]), 2, &format!("research.{key}"));
        }
    }
    f.config("research:\n  min_rank: 0\n  max_rank: 4294967295\n  limit: 0\n");
    assert!(f.check(&[]).status.success());
}

#[test]
fn regime_environment_values_preserve_numeric_contracts() {
    let f = Fixture::new();
    for key in ["RUN_MIN_SIGNALS", "RUN_RET30_MIN"] {
        for value in ["NaN", "inf", "-inf"] {
            f.refused(f.check(&[(key, value)]), 2, key);
        }
    }
    for value in ["0", "5", "1.5", "-1"] {
        f.refused(f.check(&[("RUN_MIN_SIGNALS", value)]), 2, "RUN_MIN_SIGNALS");
    }
    f.config("regime:\n  run_min_signals: 1.5\n");
    f.refused(f.check(&[]), 2, "run_min_signals");
    f.config("");
    assert!(f
        .check(&[("RUN_MIN_SIGNALS", "4"), ("RUN_RET30_MIN", "-0.1")])
        .status
        .success());
}

#[test]
fn llm_timeout_is_a_representable_positive_whole_duration() {
    let f = Fixture::new();
    for value in ["inf", "NaN", "-1", "0", "1.5", "1e100"] {
        f.config(&format!(
            "research:\n  llm:\n    command: unused\n    timeout_s: {value}\n"
        ));
        f.refused(f.research(), 2, "timeout_s");
    }
    f.config("research:\n  llm:\n    command: unused\n    timeout_s: 30\n");
    assert!(f.research().status.success());
}
