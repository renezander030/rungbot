//! `rungbot-backtest` — the ladder replayed over history.
//!
//! Four backtests and a set of historical replays, all pure computation: price history
//! and a starting book go in, a report comes out. Reading caches and fetching candles is
//! the CLI's job (`rungbot backtest ...`).
//!
//! * [`invariants`] — scripted price paths through the live ladder, asserting its rules.
//! * [`window`] — the ladder *as configured* over a trailing window of real prices, with
//!   dollar bookkeeping, per-pair minimum notional and rollback of skipped trades.
//! * [`sweep`] — A/B variants of the ladder over the same window and book.
//! * [`monthly`] — several windows plus the sweep and per-coin band probes, rolled into
//!   one verdict and an expectation file a divergence check can steer against.
//! * [`replay`] — cycle studies: bull-confirmation replays, cycle-top anatomy, the bull
//!   sell policy over past tops, current market microstate.
//!
//! The report formats are a contract. The monthly verdict reads the window and sweep
//! reports back with patterns, so every line is produced with Python's exact number
//! formatting ([`py`]) and pinned by golden tests against the reference implementation.

#![forbid(unsafe_code)]
#![deny(clippy::all)]

pub mod exact;
pub mod invariants;
pub mod monthly;
pub mod py;
pub mod replay;
pub mod sweep;
pub mod window;

use py::Py;

/// Hourly or daily prices per coin, `[(epoch_seconds, price)]`, in file order.
///
/// This is the shape of the window cache (`bt-hist-{days}d.json`): a JSON object of
/// `symbol -> [[ts, price], ...]`. Order matters — the first coin's timestamps are the
/// replay's clock, exactly as in the reference.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct History(pub Vec<(String, Vec<(i64, f64)>)>);

impl History {
    pub fn parse(text: &str) -> Result<History, String> {
        let v = py::loads(text)?;
        let mut out = Vec::new();
        for (k, pts) in v.items() {
            let sym = k
                .as_str()
                .ok_or("history keys must be symbols")?
                .to_string();
            let mut series = Vec::new();
            for p in pts.as_list() {
                let pair = p.as_list();
                if pair.len() < 2 {
                    return Err(format!("{sym}: each point must be [ts, price]"));
                }
                let t = match &pair[0] {
                    Py::Int(t) => *t,
                    value => {
                        let t = value
                            .as_f64()
                            .ok_or_else(|| format!("history {sym}: timestamp must be a number"))?;
                        if !t.is_finite()
                            || t.fract() != 0.0
                            || t < i64::MIN as f64
                            || t >= -(i64::MIN as f64)
                        {
                            return Err(format!("history {sym}: timestamp must be whole seconds within the signed 64-bit range"));
                        }
                        t as i64
                    }
                };
                let px = pair[1].as_f64().ok_or("price must be a number")?;
                series.push((t, px));
            }
            out.push((sym, series));
        }
        if out.is_empty() {
            return Err("history has no coins".into());
        }
        let h = History(out);
        h.check()?;
        Ok(h)
    }

    /// Every series has two points or more, in strictly rising time, and every price is
    /// a positive number. A short series cannot be replayed, a repeated or backward
    /// timestamp (a paged fetch that overlapped) would bend the replay's clock, and a
    /// zero, negative or NaN price (a feed's placeholder for a missing close) would be
    /// passed over as if the market had not moved, so all three are refused by name.
    pub fn check(&self) -> Result<(), String> {
        for (sym, pts) in &self.0 {
            if pts.len() < 2 {
                return Err(format!(
                    "history {sym} has {} point(s); a replay needs two or more",
                    pts.len()
                ));
            }
            if let Some((t, px)) = pts.iter().find(|p| !(p.1 > 0.0 && p.1.is_finite())) {
                return Err(format!(
                    "history {sym}: price {px} at timestamp {t}; prices must be positive numbers"
                ));
            }
            if let Some(w) = pts.windows(2).find(|w| w[1].0 <= w[0].0) {
                return Err(format!(
                    "history {sym}: timestamp {} follows {}; points must rise in time",
                    w[1].0, w[0].0
                ));
            }
        }
        Ok(())
    }

    /// Places where a series skips time: consecutive points further apart than three
    /// times that series' median spacing (the tool's points are daily, so the step
    /// needs no flag). Returns `(symbol, from_ts, to_ts)` in series order.
    pub fn gaps(&self) -> Vec<(String, i64, i64)> {
        let mut out = Vec::new();
        for (sym, pts) in &self.0 {
            let Some(step) = median_step(pts) else {
                continue;
            };
            for w in pts.windows(2) {
                if (i128::from(w[1].0) - i128::from(w[0].0)) as f64 > 3.0 * step {
                    out.push((sym.clone(), w[0].0, w[1].0));
                }
            }
        }
        out
    }

    /// Places where a series has two points much closer than its usual spacing: less
    /// than half that series' median step apart. A feed that writes a second bar for one
    /// period (one stamped at midnight and one at the session open, or a day split
    /// across a time zone change) puts such a pair in, and the replay would trade it as
    /// an extra price move. A series' last point is left out: price feeds end on the
    /// live price at fetch time, off the grid by design. Returns `(symbol, previous_ts,
    /// ts, median_step_s)` in series order.
    pub fn crowded(&self) -> Vec<(String, i64, i64, f64)> {
        let mut out = Vec::new();
        for (sym, pts) in &self.0 {
            let Some(step) = median_step(pts) else {
                continue;
            };
            for w in pts[..pts.len() - 1].windows(2) {
                if ((i128::from(w[1].0) - i128::from(w[0].0)) as f64) < step / 2.0 {
                    out.push((sym.clone(), w[0].0, w[1].0, step));
                }
            }
        }
        out
    }

    /// Runs where a series repeats one price exactly: four consecutive points or more,
    /// spanning a day or more. A feed that carries the last price
    /// forward over a halt or an empty market writes such runs, and the replay would
    /// trade them as real prices. Returns `(symbol, from_ts, to_ts, points)` in series
    /// order.
    pub fn flat_runs(&self) -> Vec<(String, i64, i64, usize)> {
        let mut out = Vec::new();
        for (sym, pts) in &self.0 {
            let mut start = 0;
            for i in 1..=pts.len() {
                if i < pts.len() && pts[i].1 == pts[start].1 {
                    continue;
                }
                let (from, to, n) = (pts[start].0, pts[i - 1].0, i - start);
                if n >= FLAT_POINTS && i128::from(to) - i128::from(from) >= i128::from(FLAT_SPAN_S)
                {
                    out.push((sym.clone(), from, to, n));
                }
                start = i;
            }
        }
        out
    }

    /// Series whose last point is more than three of its own median steps before the
    /// latest last point across all series (a coin whose history stops). Returns
    /// `(symbol, last_ts)` in series order.
    pub fn ends_early(&self) -> Vec<(String, i64)> {
        let Some(latest) = self
            .0
            .iter()
            .filter_map(|(_, p)| p.last())
            .map(|p| p.0)
            .max()
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (sym, pts) in &self.0 {
            let (Some(step), Some(last)) = (median_step(pts), pts.last()) else {
                continue;
            };
            if (i128::from(latest) - i128::from(last.0)) as f64 > 3.0 * step {
                out.push((sym.clone(), last.0));
            }
        }
        out
    }

    pub fn to_json(&self) -> String {
        Py::Dict(
            self.0
                .iter()
                .map(|(s, pts)| {
                    (
                        Py::from(s.as_str()),
                        Py::List(
                            pts.iter()
                                .map(|(t, p)| Py::List(vec![Py::Int(*t), Py::Float(*p)]))
                                .collect(),
                        ),
                    )
                })
                .collect(),
        )
        .json(None)
    }

    pub fn get(&self, sym: &str) -> Option<&Vec<(i64, f64)>> {
        self.0.iter().find(|(s, _)| s == sym).map(|(_, v)| v)
    }
}

/// An ordered `name -> number` map, as the book file stores it.
pub type Named = Vec<(String, f64)>;

pub fn named_get(m: &Named, k: &str) -> Option<f64> {
    m.iter().find(|(n, _)| n == k).map(|(_, v)| *v)
}

pub fn named_set(m: &mut Named, k: &str, v: f64) {
    match m.iter_mut().find(|(n, _)| n == k) {
        Some(slot) => slot.1 = v,
        None => m.push((k.to_string(), v)),
    }
}

/// The starting book: holdings per coin, free stable per venue, each pair's minimum
/// order notional, and how many coins share each venue's stable bag.
///
/// Same shape as `bt-book.json`, which the window run writes and the sweep reads, so
/// both replay the identical book.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Book {
    pub held: Named,
    pub stable: Named,
    pub min_notional: Named,
    pub counts: Vec<(String, i64)>,
}

fn named_from(v: Option<&Py>, field: &str) -> Result<Named, String> {
    let mut out = Vec::new();
    if let Some(v) = v {
        if !matches!(v, Py::Dict(_)) {
            return Err(format!("book.{field} must be a mapping"));
        }
        for (k, x) in v.items() {
            let k = k.as_str().ok_or("book keys must be strings")?.to_string();
            let x = x
                .as_f64()
                .ok_or_else(|| format!("book.{field} value for {k} is not a number"))?;
            if !x.is_finite() || x < 0.0 {
                return Err(format!(
                    "book.{field} value for {k} must be finite and nonnegative"
                ));
            }
            out.push((k, x));
        }
    }
    Ok(out)
}

impl Book {
    pub fn parse(text: &str) -> Result<Book, String> {
        let v = py::loads(text)?;
        if !matches!(&v, Py::Dict(_)) {
            return Err("book must be a JSON object".into());
        }
        let mut counts = Vec::new();
        if let Some(values) = v.get("counts") {
            let Py::Dict(entries) = values else {
                return Err("book.counts must be a mapping".into());
            };
            for (key, value) in entries {
                let key = key.as_str().ok_or("book keys must be strings")?;
                let count = match value {
                    Py::Int(n) if *n > 0 => *n,
                    Py::Float(n) if n.is_finite() && *n > 0.0 && n.fract() == 0.0 && *n < -(i64::MIN as f64) => *n as i64,
                    _ => return Err(format!("book.counts value for {key} must be a positive whole number within the signed 64-bit range")),
                };
                counts.push((key.to_string(), count));
            }
        }
        Ok(Book {
            held: named_from(v.get("held"), "held")?,
            stable: named_from(v.get("stable"), "stable")?,
            min_notional: named_from(v.get("min_notional"), "min_notional")?,
            counts,
        })
    }

    pub fn to_py(&self) -> Py {
        let m = |n: &Named| {
            Py::Dict(
                n.iter()
                    .map(|(k, v)| (Py::from(k.as_str()), Py::Float(*v)))
                    .collect(),
            )
        };
        Py::Dict(vec![
            ("held".into(), m(&self.held)),
            ("stable".into(), m(&self.stable)),
            ("min_notional".into(), m(&self.min_notional)),
            (
                "counts".into(),
                Py::Dict(
                    self.counts
                        .iter()
                        .map(|(k, v)| (Py::from(k.as_str()), Py::Int(*v)))
                        .collect(),
                ),
            ),
        ])
    }

    pub fn to_json(&self) -> String {
        self.to_py().json(None)
    }
}

/// Median spacing between consecutive points; `None` for fewer than two points.
/// Fewest repeated points [`History::flat_runs`] reports.
const FLAT_POINTS: usize = 4;
/// Shortest span, in seconds, [`History::flat_runs`] reports.
const FLAT_SPAN_S: i64 = 86_400;

fn median_step(pts: &[(i64, f64)]) -> Option<f64> {
    let d: Vec<f64> = pts
        .windows(2)
        .map(|w| (i128::from(w[1].0) - i128::from(w[0].0)) as f64)
        .collect();
    (!d.is_empty()).then(|| py::median(&d))
}

/// How a configured cost basis prints. A whole number was written as one.
pub fn entry_text(v: Option<f64>) -> String {
    match v {
        None => "None".into(),
        Some(x) if x.fract() == 0.0 && x.abs() < 1e16 => format!("{}", x as i64),
        Some(x) => py::repr(x),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_history_must_rise_in_time_with_two_points_a_coin() {
        assert!(History::parse(r#"{"AAA": [[1, 2.0], [2, 2.5]]}"#).is_ok());
        assert_eq!(
            History::parse(r#"{"AAA": [[1, 2.0], [2, 2.5]], "BBB": []}"#).unwrap_err(),
            "history BBB has 0 point(s); a replay needs two or more"
        );
        assert_eq!(
            History::parse(r#"{"AAA": [[1, 2.0], [3, 2.5], [3, 2.6]]}"#).unwrap_err(),
            "history AAA: timestamp 3 follows 3; points must rise in time"
        );
        assert!(History::parse(r#"{"AAA": [[5, 2.0], [4, 2.5]]}"#).is_err());
    }

    const DAY: i64 = 86_400;

    fn series(sym: &str, days: &[i64]) -> (String, Vec<(i64, f64)>) {
        (
            sym.to_string(),
            days.iter().map(|d| (d * DAY, 1.0 + *d as f64)).collect(),
        )
    }

    #[test]
    fn gaps_none_one_and_single_series() {
        let h = History(vec![series("AAA", &[0, 1, 2, 3, 4])]);
        assert!(h.gaps().is_empty());
        let h = History(vec![series("AAA", &[0, 1, 2, 3, 10, 11, 12])]);
        assert_eq!(h.gaps(), vec![("AAA".to_string(), 3 * DAY, 10 * DAY)]);
        // a spacing of exactly three steps is not a gap
        let h = History(vec![series("AAA", &[0, 1, 2, 5, 6, 7])]);
        assert!(h.gaps().is_empty());
    }

    #[test]
    fn flat_runs_need_four_points_and_a_day() {
        let pts = |px: &[f64]| -> Vec<(i64, f64)> {
            px.iter()
                .enumerate()
                .map(|(d, p)| (d as i64 * DAY, *p))
                .collect()
        };
        let h = History(vec![("AAA".into(), pts(&[1.0, 2.0, 2.0, 2.0, 2.0, 3.0]))]);
        assert_eq!(h.flat_runs(), vec![("AAA".to_string(), DAY, 4 * DAY, 4)]);
        // three repeats are a quiet market, not a carried-forward feed
        let h = History(vec![("AAA".into(), pts(&[1.0, 2.0, 2.0, 2.0, 3.0]))]);
        assert!(h.flat_runs().is_empty());
        // a run at the end of a series counts
        let h = History(vec![("AAA".into(), pts(&[1.0, 5.0, 5.0, 5.0, 5.0, 5.0]))]);
        assert_eq!(h.flat_runs(), vec![("AAA".to_string(), DAY, 5 * DAY, 5)]);
        // four hourly repeats span less than a day
        let hourly: Vec<(i64, f64)> = (0..6).map(|i| (i * 3600, 7.0)).collect();
        assert!(History(vec![("AAA".into(), hourly)]).flat_runs().is_empty());
    }

    #[test]
    fn ends_early_flags_a_series_that_stops() {
        let h = History(vec![
            series("AAA", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
            series("BBB", &[0, 1, 2, 3, 4]),
        ]);
        assert_eq!(h.ends_early(), vec![("BBB".to_string(), 4 * DAY)]);
        assert!(h.gaps().is_empty());
    }

    #[test]
    fn ends_early_quiet_when_ends_are_equal_or_close() {
        let h = History(vec![
            series("AAA", &[0, 1, 2, 3]),
            series("BBB", &[0, 1, 2, 3]),
        ]);
        assert!(h.ends_early().is_empty());
        let h = History(vec![
            series("AAA", &[0, 1, 2, 3, 4]),
            series("BBB", &[0, 1, 2, 3]),
        ]);
        assert!(h.ends_early().is_empty());
        let h = History(vec![series("AAA", &[0, 1, 2, 3])]);
        assert!(h.ends_early().is_empty());
    }
}
