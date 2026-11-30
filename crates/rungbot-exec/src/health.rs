//! `rungbot-exec health`: is the scheduled run still running, and can it trade?
//!
//! Read-only. It reads the run config, the decision log's last `run` line, the order
//! journal, the halt file and the balances snapshot, and calls no venue. Exit 1 when a
//! check fails, so a timer or a monitor can alert on it; `--strict` also fails on a
//! warning.

use std::path::Path;

use serde_json::{json, Value};

use crate::run::config::RunConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Fail => "fail",
        }
    }

    /// The four-column tag a text report leads each line with.
    pub fn tag(self) -> &'static str {
        match self {
            Level::Ok => "ok  ",
            Level::Warn => "WARN",
            Level::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub level: Level,
    pub message: String,
}

fn check(level: Level, message: impl Into<String>) -> Check {
    Check {
        level,
        message: message.into(),
    }
}

/// The time and trade mode of the newest `run` line in a decision log.
pub fn last_run(log: &str) -> Option<(f64, String)> {
    log.lines().rev().find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        if v.get("kind")?.as_str()? != "run" {
            return None;
        }
        let ts = v.get("ts")?.as_f64()?;
        let mode = v
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Some((ts, mode))
    })
}

/// How long the venue's cancel of an order may wait for the run to re-ladder its cash
/// before health warns. A run every 30 minutes sweeps it well inside this.
pub const UNSWEPT_WARN_S: f64 = 2.0 * 3600.0;

/// How long an open row may go without a venue order id before `health` warns: a run
/// writes the row just before it calls the venue, so a younger one may be mid-placement.
pub const NO_VENUE_ID_WARN_S: f64 = 15.0 * 60.0;

fn minutes(s: f64) -> String {
    format!("{:.0} min", s / 60.0)
}

/// Every check, in the order it prints.
///
/// `max_rest_days` above zero also warns about open orders placed longer ago than that.
pub fn report(cfg: &RunConfig, now: f64, max_age_min: f64, max_rest_days: f64) -> Vec<Check> {
    let mut out = Vec::new();

    let log = cfg.decisions_path();
    match std::fs::read_to_string(&log) {
        Err(_) => out.push(check(
            Level::Fail,
            format!(
                "no decision log at {}: no run has been recorded",
                log.display()
            ),
        )),
        Ok(text) => match last_run(&text) {
            None => out.push(check(
                Level::Fail,
                format!("{} holds no completed run", log.display()),
            )),
            Some((ts, mode)) => {
                let age = now - ts;
                let mode = if mode.is_empty() {
                    String::new()
                } else {
                    format!(" (mode {mode})")
                };
                if age < 0.0 {
                    out.push(check(
                        Level::Fail,
                        format!(
                            "last run timestamp is {} in the future{mode}",
                            minutes(-age)
                        ),
                    ));
                } else if max_age_min > 0.0 && age > max_age_min * 60.0 {
                    out.push(check(
                        Level::Fail,
                        format!(
                            "last run {} ago{mode}, over --max-age {max_age_min} min",
                            minutes(age)
                        ),
                    ));
                } else {
                    out.push(check(
                        Level::Ok,
                        format!("last run {} ago{mode}", minutes(age)),
                    ));
                }
            }
        },
    }

    let jpath = cfg.journal_path();
    if jpath.exists() {
        match crate::store::load_journal(&jpath) {
            Ok(j) => {
                let open = j.open_orders(None);
                let failing = j.failing_polls().len();
                out.push(check(
                    Level::Ok,
                    format!("journal reads: {} open order(s)", open.len()),
                ));
                let dupes = j.duplicate_open().len();
                let empty = j.filled_without_amount().len();
                let resting = if max_rest_days > 0.0 {
                    j.resting_before(now - max_rest_days * 86_400.0).len()
                } else {
                    0
                };
                let unswept = j
                    .venue_cancelled_unswept(None)
                    .iter()
                    .filter(|o| now - o.status_ts.unwrap_or(now) > UNSWEPT_WARN_S)
                    .count();
                let unpolled = j.open_without_venue_id(now - NO_VENUE_ID_WARN_S).len();
                // One warning per journal condition, in this order, only when it holds.
                let warnings = [
                    (
                        failing,
                        format!(
                            "{failing} open order(s) whose last poll failed (rungbot-exec status)"
                        ),
                    ),
                    (
                        dupes,
                        format!(
                            "{dupes} open order(s) share a venue, pair, side and price with \
                             another (rungbot-exec status)"
                        ),
                    ),
                    (
                        empty,
                        format!(
                            "{empty} order(s) marked filled with no filled amount: nothing \
                             was booked (rungbot-exec status)"
                        ),
                    ),
                    (
                        resting,
                        format!(
                            "{resting} open order(s) resting over {max_rest_days} day(s) \
                             (rungbot-exec status)"
                        ),
                    ),
                    (
                        unswept,
                        format!(
                            "{unswept} order(s) the venue cancelled over {} ago, cash not \
                             re-laddered (rungbot-exec status)",
                            minutes(UNSWEPT_WARN_S)
                        ),
                    ),
                    (
                        unpolled,
                        format!(
                            "{unpolled} open order(s) with no venue order id for over {}: \
                             reconcile cannot poll them (rungbot-exec status)",
                            minutes(NO_VENUE_ID_WARN_S)
                        ),
                    ),
                ];
                for (n, message) in warnings {
                    if n > 0 {
                        out.push(check(Level::Warn, message));
                    }
                }
            }
            Err(e) => out.push(check(Level::Fail, format!("journal does not read: {e}"))),
        }
    } else {
        out.push(check(
            Level::Ok,
            format!("no journal yet at {}", jpath.display()),
        ));
    }

    let live = cfg.trade_mode == "live" && cfg.live_trading_enabled;
    out.push(check(
        Level::Ok,
        format!(
            "trade mode {}{}",
            cfg.trade_mode,
            if cfg.trade_mode == "live" && !cfg.live_trading_enabled {
                " (live_trading_enabled is off: nothing is placed)"
            } else {
                ""
            }
        ),
    ));
    if live && cfg.halt_file.exists() {
        out.push(check(
            Level::Warn,
            format!(
                "halt file {} is present: nothing is placed",
                cfg.halt_file.display()
            ),
        ));
    }

    let bal = crate::balances::balances_path(cfg);
    if let Some(ts) = snapshot_ts(&bal) {
        let age = now - ts;
        if age > 6.0 * 3600.0 {
            out.push(check(
                Level::Warn,
                format!("balances snapshot is {} old", minutes(age)),
            ));
        }
    }
    out
}

fn snapshot_ts(path: &Path) -> Option<f64> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    v.get("ts")?.as_f64()
}

pub fn to_json(checks: &[Check]) -> Value {
    json!({
        "ok": checks.iter().all(|c| c.level != Level::Fail),
        "checks": checks
            .iter()
            .map(|c| json!({ "level": c.level.as_str(), "message": c.message }))
            .collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_run_line_wins_and_other_lines_are_skipped() {
        let log = concat!(
            "{\"ts\": 100.0, \"kind\": \"run\", \"mode\": \"dry\"}\n",
            "{\"ts\": 200.0, \"kind\": \"run\", \"mode\": \"live\"}\n",
            "{\"ts\": 250.0, \"kind\": \"skip\", \"src\": \"ladder\"}\n",
            "not json\n",
        );
        assert_eq!(last_run(log), Some((200.0, "live".into())));
        assert_eq!(last_run("{\"ts\": 1, \"kind\": \"done\"}\n"), None);
    }

    fn config(dir: &Path) -> RunConfig {
        let yaml = dir.join("run.yaml");
        std::fs::write(
            &yaml,
            format!(
                "watchlist:\n  AAA: a\nrouting:\n  AAA: gate AAA_USDT USDT\nstate_dir: \"{}\"\nhalt_file: \"{}\"\n",
                dir.display(),
                dir.join("HALT").display()
            ),
        )
        .unwrap();
        RunConfig::load(&yaml).unwrap()
    }

    #[test]
    fn a_run_older_than_the_limit_fails_and_a_fresh_one_passes() {
        let d = std::env::temp_dir().join(format!("rungbot-health-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let cfg = config(&d);

        let none = report(&cfg, 10_000.0, 60.0, 0.0);
        assert_eq!(none[0].level, Level::Fail, "{none:?}");

        std::fs::write(
            cfg.decisions_path(),
            "{\"ts\": 1000.0, \"kind\": \"run\", \"mode\": \"live\"}\n",
        )
        .unwrap();
        let fresh = report(&cfg, 1000.0 + 30.0 * 60.0, 60.0, 0.0);
        assert_eq!(fresh[0].level, Level::Ok, "{fresh:?}");
        assert!(fresh.iter().all(|c| c.level != Level::Fail), "{fresh:?}");

        let stale = report(&cfg, 1000.0 + 90.0 * 60.0, 60.0, 0.0);
        assert_eq!(stale[0].level, Level::Fail);
        assert!(
            stale[0].message.contains("90 min ago"),
            "{}",
            stale[0].message
        );
        assert_eq!(to_json(&stale)["ok"], json!(false));

        std::fs::write(
            cfg.journal_path(),
            "{\"c1\": {\"client_id\": \"c1\", \"status\": \"cancelled\", \"status_ts\": 1000.0},\
              \"c2\": {\"client_id\": \"c2\", \"status\": \"cancelled\", \"status_ts\": 8000.0}}",
        )
        .unwrap();
        let unswept = |now: f64| {
            report(&cfg, now, 0.0, 0.0)
                .into_iter()
                .filter(|c| c.level == Level::Warn && c.message.contains("cash not re-laddered"))
                .map(|c| c.message)
                .collect::<Vec<_>>()
        };
        assert!(
            unswept(1000.0 + 3600.0).is_empty(),
            "inside the grace period"
        );
        assert!(unswept(1000.0 + 3.0 * 3600.0)[0].starts_with("1 order(s)"));

        std::fs::write(cfg.journal_path(), "{ not json").unwrap();
        let broken = report(&cfg, 1000.0, 60.0, 0.0);
        assert!(broken
            .iter()
            .any(|c| c.level == Level::Fail && c.message.starts_with("journal does not read")));
        let _ = std::fs::remove_dir_all(&d);
    }

    fn write_journal(cfg: &RunConfig, rows: &str) {
        std::fs::write(cfg.journal_path(), rows).unwrap();
    }

    fn warnings(cfg: &RunConfig, now: f64) -> Vec<String> {
        report(cfg, now, 0.0, 0.0)
            .into_iter()
            .filter(|c| c.level == Level::Warn)
            .map(|c| c.message)
            .collect()
    }

    #[test]
    fn duplicate_open_orders_warn_and_a_clean_journal_does_not() {
        let d = std::env::temp_dir().join(format!("rungbot-health-dup-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let cfg = config(&d);
        let row = |c: &str, price: f64| {
            format!(
                "\"{c}\": {{\"client_id\": \"{c}\", \"status\": \"open\", \"exch\": \"gate\", \
                 \"pair\": \"AAA_USDT\", \"side\": \"buy\", \"price\": {price}}}"
            )
        };
        write_journal(&cfg, &format!("{{{}, {}}}", row("c1", 1.0), row("c2", 2.0)));
        assert!(warnings(&cfg, 1000.0).is_empty());
        write_journal(&cfg, &format!("{{{}, {}}}", row("c1", 1.0), row("c2", 1.0)));
        let w = warnings(&cfg, 1000.0);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].starts_with("2 open order(s) share a venue, pair, side and price"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_filled_row_with_no_amount_warns() {
        let d = std::env::temp_dir().join(format!("rungbot-health-fill-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let cfg = config(&d);
        write_journal(
            &cfg,
            "{\"c1\": {\"client_id\": \"c1\", \"status\": \"filled\", \"filled_ts\": 900.0, \
             \"filled_base\": 1.0}}",
        );
        assert!(warnings(&cfg, 1000.0).is_empty());
        write_journal(
            &cfg,
            "{\"c1\": {\"client_id\": \"c1\", \"status\": \"filled\", \"filled_ts\": 900.0}}",
        );
        let w = warnings(&cfg, 1000.0);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].starts_with("1 order(s) marked filled with no filled amount"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_open_row_without_a_venue_id_warns_after_the_grace() {
        let d = std::env::temp_dir().join(format!("rungbot-health-noid-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let cfg = config(&d);
        let row = |id: &str, ts: f64| {
            format!(
                "{{\"c1\": {{\"client_id\": \"c1\", \"status\": \"pending\", \"exch\": \"gate\", \
                 \"pair\": \"AAA_USDT\", \"side\": \"buy\", \"price\": 1.0, \"ts\": {ts}{id}}}}}"
            )
        };
        let now = 10_000.0;
        // with a venue id it is polled as usual
        write_journal(&cfg, &row(", \"order_id\": \"o1\"", now - 3600.0));
        assert!(warnings(&cfg, now).is_empty());
        // without one, a young row may be mid-placement
        write_journal(&cfg, &row("", now - 60.0));
        assert!(warnings(&cfg, now).is_empty());
        write_journal(&cfg, &row(", \"order_id\": \"\"", now - 3600.0));
        let w = warnings(&cfg, now);
        assert_eq!(
            w,
            ["1 open order(s) with no venue order id for over 15 min: reconcile cannot poll them (rungbot-exec status)"]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn long_resting_open_orders_warn_only_when_asked() {
        let d = std::env::temp_dir().join(format!("rungbot-health-rest-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let cfg = config(&d);
        let day = 86_400.0;
        write_journal(
            &cfg,
            "{\"c1\": {\"client_id\": \"c1\", \"status\": \"open\", \"ts\": 1000.0, \"order_id\": \"o1\"},\
              \"c2\": {\"client_id\": \"c2\", \"status\": \"open\", \"ts\": 400000.0, \"order_id\": \"o2\"},\
              \"c3\": {\"client_id\": \"c3\", \"status\": \"filled\", \"ts\": 1000.0}}",
        );
        let now = 1000.0 + 4.0 * day;
        assert!(warnings(&cfg, now).is_empty(), "off by default");
        let rest = |days: f64| {
            report(&cfg, now, 0.0, days)
                .into_iter()
                .filter(|c| c.level == Level::Warn)
                .map(|c| c.message)
                .collect::<Vec<_>>()
        };
        let w = rest(3.0);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].starts_with("1 open order(s) resting over 3 day(s)"));
        assert!(rest(5.0).is_empty(), "inside the limit");
        let _ = std::fs::remove_dir_all(&d);
    }
}
