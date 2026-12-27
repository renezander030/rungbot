//! `rungbot backtest ...` — the ladder replayed over history. Reads caches, fetches
//! public candles, writes reports; every calculation lives in `rungbot-backtest`.

use std::path::{Path, PathBuf};

use rungbot_backtest::monthly::{self, MonthlyOpts};
use rungbot_backtest::py::{loads, Py};
use rungbot_backtest::replay::alt_confirm::{self, AltCoin, LiveRungs};
use rungbot_backtest::replay::alt_top::{self, Ladder, Series};
use rungbot_backtest::replay::btc_confirm::{self, default_shapes, Btc};
use rungbot_backtest::replay::data::{self, Bar};
use rungbot_backtest::replay::microstate::{self, Orders, Watch};
use rungbot_backtest::replay::sellpolicy_replay::{self, Closes};
use rungbot_backtest::replay::{btc_confirm_analysis, btc_top};
use rungbot_backtest::sweep::{self, SweepOpts};
use rungbot_backtest::window::{self, WindowOpts};
use rungbot_backtest::{invariants, Book, History};
use rungbot_core::candles::{self, Fault};
use rungbot_core::{time, Venue};

use crate::config_file::CliConfig;
use crate::{history, Args, Failure};

/// A neutral study file to start from: `rungbot backtest replay example > study.json`.
pub const STUDY_EXAMPLE: &str = include_str!("../assets/study.example.json");

pub const USAGE: &str = "\
rungbot backtest — the ladder replayed over history. Never trades.

USAGE:
  rungbot backtest invariants
  rungbot backtest window  --book FILE [--days N] [--bag USD] [--max-order USD]
                           [--fee-pct PCT] [--history FILE] [--cache-dir DIR] [--refresh]
  rungbot backtest sweep   [--days N] [--book FILE] [--history FILE] [--bag USD]
  rungbot backtest monthly --book FILE [--windows 28,90,180] [--expect FILE]
                           [--dry-run] [--notify] [--drift-band PCT] [--no-percoin]
                           [--percoin-min-gain PP] [--sweep-bag USD] [--now EPOCH]
  rungbot backtest replay <study> [--study FILE] [--out DIR] [--cache-dir DIR]

REPLAY STUDIES:
  example               print a study file to start from
  fetch                 cache daily candles for every source in the study
                        (--sources a:B,c:D adds more; --force refetches)
  btc-confirm           BTC bull confirmations and the dip rungs after each
                        (--variants nobreadth,btcbreadth; --recent-from DATE)
  btc-confirm-analysis  follow-up on btc-confirm (--tranche USD)
  alt-confirm           do BTC confirmations transfer to the alts?
  alt-sweep             depth/weight profiles over alt-confirm's events
  alt-current           the live rungs against the current event
  btc-top               anatomy of BTC cycle tops (--cutoff DATE)
  alt-top               the alts at each cycle top, and the ladder's capture
  sellpolicy            the bull sell policy over btc-top's and alt-top's tops
  microstate            30-day microstate against the resting orders

The window, sweep and monthly runs read the config's coins and ladder. `window
--fee-pct 0.2` charges 0.2% of every simulated buy and sell and prints the total;
without it the window replays fee-free. The start book
(--book) is JSON: {\"held\": {\"BTC\": 0.05}, \"stable\": {\"binance\": 800},
\"min_notional\": {\"BTC\": 5}}. A coin's price history comes from CoinGecko: set
`coingecko: <id>` on each coin whose venue is not coingecko.

ENVIRONMENT:
  RUNGBOT_BT_DAYS, RUNGBOT_BT_WINDOWS, RUNGBOT_BT_BAG, RUNGBOT_MAX_ORDER_USD,
  RUNGBOT_BT_FEE_PCT,
  RUNGBOT_DRIFT_BAND_PCT, RUNGBOT_BT_PERCOIN=0, RUNGBOT_BT_PERCOIN_MIN_GAIN
  DRY_RUN=1          monthly: print the verdict mail instead of sending it

The monthly verdict goes out with --notify: by email (Resend, text only) when the
config's notify block has one, and to its webhook when set.
";

fn other(e: impl std::fmt::Display) -> Failure {
    Failure::Other(e.to_string())
}

fn env_f(key: &str) -> Result<Option<f64>, Failure> {
    match std::env::var(key) {
        Ok(v) => v
            .trim()
            .parse::<f64>()
            .map(Some)
            .map_err(|e| Failure::Config(format!("{key}: {e}"))),
        Err(_) => Ok(None),
    }
}

fn flag_f(args: &Args, k: &str, env: &str) -> Result<Option<f64>, Failure> {
    let value = match args.get(k) {
        Some(v) => v
            .parse::<f64>()
            .map(Some)
            .map_err(|e| Failure::Other(format!("--{k}: {e}")))?,
        None => env_f(env)?,
    };
    if let Some(x) = value {
        let valid = x.is_finite()
            && match k {
                "days" => x >= 1.0 && x.fract() == 0.0 && x < -(i64::MIN as f64),
                "fee-pct" => (0.0..100.0).contains(&x),
                "bag" | "sweep-bag" | "max-order" => x >= 0.0,
                _ => true,
            };
        if !valid {
            return Err(other(format!("--{k} ({env}): invalid numeric value {x}")));
        }
    }
    Ok(value)
}

fn base_dir(env_key: &str, fallback: &str) -> PathBuf {
    match std::env::var(env_key) {
        Ok(v) if !v.trim().is_empty() => PathBuf::from(v),
        _ => std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(fallback),
    }
}

fn cache_dir(args: &Args) -> PathBuf {
    args.path("cache-dir", || {
        base_dir("XDG_CACHE_HOME", ".cache")
            .join("rungbot")
            .join("backtest")
    })
}

fn read(path: &Path) -> Result<String, Failure> {
    std::fs::read_to_string(path).map_err(|e| other(format!("cannot read {}: {e}", path.display())))
}

fn write(path: &Path, text: &str) -> Result<(), Failure> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| other(format!("cannot create {}: {e}", dir.display())))?;
    }
    // tmp-and-rename, so a killed run never leaves half a file behind
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)
        .map_err(|e| other(format!("cannot write {}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, path).map_err(|e| other(format!("cannot write {}: {e}", path.display())))
}

fn now_epoch(args: &Args) -> Result<i64, Failure> {
    match args.get("now") {
        Some(v) => v
            .parse::<f64>()
            .map(|x| x as i64)
            .map_err(|e| other(format!("--now must be epoch seconds: {e}"))),
        None => std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .map_err(other),
    }
}

fn days(args: &Args) -> Result<i64, Failure> {
    Ok(flag_f(args, "days", "RUNGBOT_BT_DAYS")?.unwrap_or(28.0) as i64)
}

fn load_book(path: &Path) -> Result<Book, Failure> {
    Book::parse(&read(path)?).map_err(|e| other(format!("{}: {e}", path.display())))
}

/// `coin -> CoinGecko id`, in config order. A coin on the coingecko venue is its own id.
fn coingecko_ids(cfg: &CliConfig) -> Result<Vec<(String, String)>, Failure> {
    cfg.core
        .coins
        .iter()
        .map(|c| {
            let id = match (cfg.coingecko.get(&c.symbol), c.venue) {
                (Some(id), _) => id.clone(),
                (None, Venue::Coingecko) => c.pair.clone(),
                _ => {
                    return Err(Failure::Config(format!(
                        "coin {}: set `coingecko: <id>` for its price history",
                        c.symbol
                    )))
                }
            };
            Ok((c.symbol.clone(), id))
        })
        .collect()
}

/// A window's price history: the file given, else a cache under a day old, else fetched
/// (and cached). `Err` is the line the window report prints.
fn window_history(
    args: &Args,
    cfg: &CliConfig,
    days: i64,
) -> Result<Result<History, String>, Failure> {
    // Window and monthly replay every configured coin. Sweep deliberately has a
    // different contract: it reports and excludes coins without cached history.
    let validate = |h: History| -> Result<History, Failure> {
        for coin in &cfg.core.coins {
            if h.get(&coin.symbol).is_none() {
                return Err(other(format!(
                    "history missing configured coin {}",
                    coin.symbol
                )));
            }
        }
        Ok(h)
    };
    if let Some(file) = args.get("history") {
        return Ok(Ok(validate(
            History::parse(&read(Path::new(file))?).map_err(other)?,
        )?));
    }
    let cache = cache_dir(args).join(format!("bt-hist-{days}d.json"));
    let fresh = std::fs::metadata(&cache)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() < 86_400);
    if fresh && !args.has("refresh") {
        return Ok(Ok(validate(
            History::parse(&read(&cache)?).map_err(other)?,
        )?));
    }
    let ids = coingecko_ids(cfg)?;
    Ok(match history::window_history(&ids, days) {
        Ok(h) => {
            let h = validate(h)?;
            write(&cache, &h.to_json())?;
            Ok(h)
        }
        Err(line) => Err(line),
    })
}

fn cmd_invariants() -> Result<(), Failure> {
    let (text, ok) = invariants::run();
    print!("{text}");
    if ok {
        Ok(())
    } else {
        Err(Failure::Other(String::new()))
    }
}

/// `YYYY-MM-DD` of an epoch second, UTC.
fn utc_day(epoch: i64) -> String {
    let (y, m, d, ..) = time::civil(epoch as f64);
    format!("{y:04}-{m:02}-{d:02}")
}

/// A span in hours, one decimal at most (`9.5 h`, `24 h`), or in whole minutes below
/// an hour (`20 min`, at least `1 min`), so a close pair never reads `0 h`.
fn hours(seconds: f64) -> String {
    if seconds < 3_600.0 {
        return format!("{} min", ((seconds / 60.0).round() as i64).max(1));
    }
    let h = (seconds / 360.0).round() / 10.0;
    if h.fract() == 0.0 {
        format!("{} h", h as i64)
    } else {
        format!("{h} h")
    }
}

/// Stderr notes about a history that the replay would otherwise pass over silently.
fn history_notes(h: &History) -> Vec<String> {
    let mut out = Vec::new();
    for (sym, from, to) in h.gaps() {
        out.push(format!(
            "note: history {sym} has no points between {} and {}",
            utc_day(from),
            utc_day(to)
        ));
    }
    for (sym, from, to, n) in h.flat_runs() {
        out.push(format!(
            "note: history {sym} repeats one price for {n} points from {} to {}; a feed that carries the last price forward replays it as real",
            utc_day(from),
            utc_day(to)
        ));
    }
    for (sym, prev, at, step) in h.crowded() {
        let (.., hh, mm, _) = time::civil(at as f64);
        out.push(format!(
            "note: history {sym} has a point at {} {hh:02}:{mm:02} UTC only {} after the one before, against its usual {}; a second bar for one period replays as an extra price move",
            utc_day(at),
            hours((at - prev) as f64),
            hours(step)
        ));
    }
    let day = 86_400;
    let latest = h.0.iter().filter_map(|(_, p)| p.last()).map(|p| p.0).max();
    for (sym, last) in h.ends_early() {
        let n = (latest.unwrap_or(last) - last) / day;
        out.push(format!(
            "note: history {sym} ends {}, {n} day(s) before the others; the replay has no price for it after that",
            utc_day(last)
        ));
    }
    out
}

fn cmd_window(args: &Args, cfg: &CliConfig) -> Result<(), Failure> {
    let days = days(args)?;
    let book = load_book(Path::new(args.get("book").ok_or_else(|| {
        other("the start book comes from --book FILE (holdings, free stable per venue)")
    })?))?;
    let opts = WindowOpts {
        days,
        max_order_usd: flag_f(args, "max-order", "RUNGBOT_MAX_ORDER_USD")?
            .unwrap_or(cfg.backtest.max_order_usd),
        bag: flag_f(args, "bag", "RUNGBOT_BT_WINDOW_BAG")?,
        fee_pct: flag_f(args, "fee-pct", "RUNGBOT_BT_FEE_PCT")?.unwrap_or(0.0),
    };
    let hist = window_history(args, cfg, days)?;
    if let Ok(h) = &hist {
        for line in history_notes(h) {
            eprintln!("{line}");
        }
    }
    let run = window::run(
        &cfg.core,
        hist.as_ref().map_err(|e| e.clone()),
        &book,
        &opts,
    );
    if let Some(b) = &run.book {
        // hand the exact start book to the sweep, like the reference did
        write(&cache_dir(args).join("bt-book.json"), &b.to_json())?;
    }
    print!("{}", run.text);
    Ok(())
}

fn cmd_sweep(args: &Args, cfg: &CliConfig) -> Result<(), Failure> {
    let days = days(args)?;
    let dir = cache_dir(args);
    let book_path = args
        .get("book")
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("bt-book.json"));
    let book = if book_path.exists() {
        Some(load_book(&book_path)?)
    } else {
        None
    };
    let hist_path = args
        .get("history")
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join(format!("bt-hist-{days}d.json")));
    let hist = match std::fs::read_to_string(&hist_path) {
        Ok(t) => Ok(History::parse(&t).map_err(other)?),
        Err(_) => Err(format!(
            "FileNotFoundError: [Errno 2] No such file or directory: '{}'",
            hist_path.display()
        )),
    };
    let opts = SweepOpts {
        days,
        bag: flag_f(args, "bag", "RUNGBOT_BT_BAG")?,
        regime: cfg.regime,
    };
    let text = sweep::run(
        &cfg.core,
        hist.as_ref().map_err(|e| e.clone()),
        book.as_ref(),
        &opts,
    )
    .map_err(Failure::Other)?;
    print!("{text}");
    Ok(())
}

fn cmd_monthly(args: &Args, cfg: &CliConfig) -> Result<(), Failure> {
    let book = load_book(Path::new(args.get("book").ok_or_else(|| {
        other("the start book comes from --book FILE (holdings, free stable per venue)")
    })?))?;
    let windows: Vec<i64> = match args
        .get("windows")
        .map(str::to_string)
        .or_else(|| std::env::var("RUNGBOT_BT_WINDOWS").ok())
    {
        Some(w) => w
            .split(',')
            .filter(|x| !x.trim().is_empty())
            .map(|x| {
                x.trim()
                    .parse::<i64>()
                    .map_err(|e| other(format!("--windows: {e}")))
            })
            .collect::<Result<_, _>>()?,
        None => cfg.backtest.windows.clone(),
    };
    if windows.is_empty() || windows.iter().any(|days| *days < 1) {
        return Err(other("--windows must contain positive whole days"));
    }
    let percoin = !args.has("no-percoin")
        && std::env::var("RUNGBOT_BT_PERCOIN").as_deref() != Ok("0")
        && cfg.backtest.percoin;
    let opts = MonthlyOpts {
        windows,
        drift_band_pct: flag_f(args, "drift-band", "RUNGBOT_DRIFT_BAND_PCT")?
            .unwrap_or(cfg.backtest.drift_band_pct),
        percoin,
        percoin_min_gain: flag_f(args, "percoin-min-gain", "RUNGBOT_BT_PERCOIN_MIN_GAIN")?
            .unwrap_or(cfg.backtest.percoin_min_gain),
        max_order_usd: flag_f(args, "max-order", "RUNGBOT_MAX_ORDER_USD")?
            .unwrap_or(cfg.backtest.max_order_usd),
        sweep_bag: flag_f(args, "sweep-bag", "RUNGBOT_BT_BAG")?,
        regime: cfg.regime,
        now: now_epoch(args)?,
    };
    let fetch_err = std::cell::RefCell::new(None);
    let history_for = |d: i64| match window_history(args, cfg, d) {
        Ok(h) => h,
        Err(e) => {
            let msg = match &e {
                Failure::Config(m) | Failure::Prices(m) | Failure::Other(m) => m.clone(),
                Failure::Exit(code) => format!("history fetch exited with code {code}"),
            };
            *fetch_err.borrow_mut() = Some(msg.clone());
            Err(msg)
        }
    };
    let report = monthly::run(&cfg.core, &book, &history_for, &opts);
    if let Some(exp) = &report.expectation {
        let path = args.path("expect", || {
            base_dir("XDG_STATE_HOME", ".local/state")
                .join("rungbot")
                .join("backtest-expectation.json")
        });
        write(&path, exp)?;
    }
    // `DRY_RUN=1` is the reference's own switch for the same preview.
    let dry_env = std::env::var("DRY_RUN").as_deref() == Ok("1");
    if args.has("dry-run") || dry_env || !args.has("notify") {
        print!("{}", report.dry_run_text());
        return Ok(());
    }
    let email = cfg.notifier.email.as_ref();
    if !cfg.notify.is_configured() && email.is_none() {
        // An old config whose only channel was Telegram still runs: the verdict is printed.
        if !cfg.retired.is_empty() {
            print!("{}", report.dry_run_text());
            return Ok(());
        }
        return Err(Failure::Config(
            "--notify needs a `notify:` email or webhook in the config".into(),
        ));
    }
    // The verdict mail (Resend, text only), then the webhook when set.
    let mut sent = email.is_some_and(|e| e.send_email(&report.subject, &report.body, None));
    if cfg.notify.is_configured() {
        let empty = rungbot_core::Outcome {
            buys: Vec::new(),
            sells: Vec::new(),
            rows: Vec::new(),
            errors: Vec::new(),
            skips: Vec::new(),
            state: Default::default(),
        };
        let text = format!("{}\n\n{}", report.subject, report.body);
        let results = crate::notify::send(&cfg.notify, &empty, &text);
        sent |= results.iter().any(|(_, r)| r.is_ok());
    }
    if sent {
        println!(
            "{}",
            monthly_sent_line(report.windows_ok, opts.windows.len())
        );
        Ok(())
    } else {
        Err(Failure::Other(
            monthly_failed_line(!cfg.notify.is_configured()).into(),
        ))
    }
}

/// The line after the verdict went out, as the reference printed it.
fn monthly_sent_line(ok: usize, windows: usize) -> String {
    format!("Sent monthly backtest verdict across {ok}/{windows} windows.")
}

/// The line when nothing went out. With only the mail configured it is the
/// reference's own; with a webhook too it names the verdict.
fn monthly_failed_line(email_only: bool) -> &'static str {
    if email_only {
        "Failed to send monthly backtest email."
    } else {
        "Failed to send monthly backtest verdict."
    }
}

// ------------------------------------------------------------------ replays

struct Replay {
    cache: PathBuf,
    out: PathBuf,
    study: Py,
}

impl Replay {
    fn new(args: &Args) -> Result<Replay, Failure> {
        let cache = cache_dir(args);
        let out = args.path("out", || cache.join("replay"));
        let study = match args.get("study") {
            Some(f) => loads(&read(Path::new(f))?).map_err(|e| other(format!("{f}: {e}")))?,
            None => Py::dict(),
        };
        Ok(Replay {
            cache: cache.join("candles"),
            out,
            study,
        })
    }

    fn need(&self, key: &str) -> Result<&Py, Failure> {
        self.study
            .get(key)
            .ok_or_else(|| Failure::Config(format!("the study file (--study) needs `{key}`")))
    }

    fn file_for(&self, source: &str) -> PathBuf {
        self.cache
            .join(format!("{}.json", source.replace([':', '/'], "_")))
    }

    fn load(&self, source: &str) -> Result<Py, Failure> {
        let p = self.file_for(source);
        loads(&read(&p).map_err(|_| {
            other(format!(
                "no candle cache for {source} at {} -- run `rungbot backtest replay fetch`",
                p.display()
            ))
        })?)
        .map_err(|e| other(format!("{}: {e}", p.display())))
    }

    /// Bars for a source: `llama:` caches are price-only. The cache is checked against
    /// the candle contract ([`rungbot_core::candles`]) before any row is read.
    fn bars(&self, source: &str) -> Result<Vec<Bar>, Failure> {
        let v = self.load(source)?;
        let price_only = source.starts_with("llama:");
        let shape = if price_only {
            candles::Shape::Price
        } else {
            candles::Shape::Ohlc
        };
        self.checked(source, candles::check(candle_rows(&v).as_deref(), shape))?;
        Ok(if price_only {
            data::px_bars(&v)
        } else {
            data::ohlc(&v)
        })
    }

    /// A cache fault as the error that names the source, its file and the fault.
    fn checked(&self, source: &str, r: Result<(), candles::Fault>) -> Result<(), Failure> {
        r.map_err(|fault| {
            other(format!(
                "candle cache {source} ({}): {fault}",
                self.file_for(source).display()
            ))
        })
    }

    /// The `coinmetrics` cache, checked: `(date, price)` for every row that has both.
    fn coinmetrics(&self) -> Result<Vec<(String, f64)>, Failure> {
        let source = "coinmetrics:btc_priceusd";
        let v = self.load(source)?;
        self.checked(source, check_coinmetrics(&v))?;
        Ok(data::coinmetrics(&v))
    }

    /// The Fear & Greed cache, checked: `(epoch_seconds, value)`.
    fn fng(&self) -> Result<Vec<(i64, i64)>, Failure> {
        let source = "fng:history";
        let v = self.load(source)?;
        self.checked(source, check_fng(&v))?;
        Ok(data::fng(&v))
    }

    fn btc_source(&self) -> String {
        self.study
            .get("btc_source")
            .map(|s| s.to_py_string())
            .unwrap_or_else(|| "binance:BTCUSDT".into())
    }

    fn save(&self, name: &str, doc: &Py, indent: usize) -> Result<PathBuf, Failure> {
        let p = self.out.join(name);
        write(&p, &doc.json(Some(indent)))?;
        Ok(p)
    }

    fn doc(&self, name: &str, hint: &str) -> Result<Py, Failure> {
        let p = self.out.join(name);
        loads(
            &read(&p)
                .map_err(|_| other(format!("{} missing -- run `{hint}` first", p.display())))?,
        )
        .map_err(|e| other(format!("{}: {e}", p.display())))
    }
}

/// A candle cache's rows for [`candles::check`]; `None` when the cache is not a list.
fn candle_rows(v: &Py) -> Option<Vec<Option<candles::Row<'_>>>> {
    let Py::List(rows) = v else {
        return None;
    };
    Some(
        rows.iter()
            .map(|r| match r {
                Py::List(items) | Py::Tuple(items) => Some(candles::Row {
                    date: items.first().and_then(Py::as_str),
                    values: items.iter().skip(1).map(py_number).collect(),
                }),
                _ => None,
            })
            .collect(),
    )
}

/// A JSON number or numeric string as a price; a bool, null or other text is none.
fn py_number(v: &Py) -> Option<f64> {
    match v {
        Py::Bool(_) => None,
        other => other.as_f64(),
    }
}

/// The `coinmetrics` contract: a list (or `{"data": [...]}`) of rows, each an object or a
/// `[date, price]` list. Rows without a price are skipped, as [`data::coinmetrics`] does;
/// the priced rows need a valid date and a finite, positive price, dates rising, and at
/// least one of them.
fn check_coinmetrics(v: &Py) -> Result<(), Fault> {
    let whole = |message| Fault { row: None, message };
    let rows = match v.get("data") {
        Some(d @ Py::List(_)) => d.as_list(),
        Some(_) => return Err(whole("`data` must be a list of rows")),
        None => match v {
            Py::List(rows) => rows.as_slice(),
            _ => return Err(whole("expected a list of rows")),
        },
    };
    let mut priced: Vec<Option<candles::Row<'_>>> = Vec::new();
    for (index, r) in rows.iter().enumerate() {
        let (date, price) = match r {
            Py::Dict(_) => (
                r.get("time")
                    .filter(|x| x.truthy())
                    .or_else(|| r.get("date")),
                r.get("PriceUSD")
                    .filter(|x| x.truthy())
                    .or_else(|| r.get("price")),
            ),
            Py::List(x) | Py::Tuple(x) if x.len() >= 2 => (Some(&x[0]), Some(&x[1])),
            _ => {
                return Err(Fault {
                    row: Some(index + 1),
                    message: "a row must be an object or a [date, price] list",
                })
            }
        };
        let (Some(date), Some(price)) = (date, price) else {
            continue;
        };
        if !(date.truthy() && price.truthy()) {
            continue;
        }
        let row = candles::Row {
            date: date.as_str().map(|d| d.get(..10).unwrap_or(d)),
            values: vec![py_number(price)],
        };
        candles::check(
            Some(std::slice::from_ref(&Some(row))),
            candles::Shape::Price,
        )
        .map_err(|f| Fault {
            row: Some(index + 1),
            ..f
        })?;
        priced.push(Some(candles::Row {
            date: date.as_str().map(|d| d.get(..10).unwrap_or(d)),
            values: vec![py_number(price)],
        }));
        let n = priced.len();
        if n >= 2 {
            candles::check(Some(&priced[n - 2..]), candles::Shape::Price).map_err(|f| Fault {
                row: Some(index + 1),
                ..f
            })?;
        }
    }
    if priced.is_empty() {
        return Err(whole("no priced rows"));
    }
    Ok(())
}

/// The Fear & Greed contract: a non-empty list of `{"timestamp", "value"}` objects with
/// finite numbers, one row per timestamp. The index lists newest first, so any order.
fn check_fng(v: &Py) -> Result<(), Fault> {
    let whole = |message| Fault { row: None, message };
    let Py::List(rows) = v else {
        return Err(whole("expected a list of rows"));
    };
    if rows.is_empty() {
        return Err(whole("no rows"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (index, r) in rows.iter().enumerate() {
        let fail = |message| Fault {
            row: Some(index + 1),
            message,
        };
        if !matches!(r, Py::Dict(_)) {
            return Err(fail("a row must be an object"));
        }
        let (Some(t), Some(x)) = (r.get("timestamp"), r.get("value")) else {
            return Err(fail("a row needs `timestamp` and `value`"));
        };
        let (Some(t), Some(x)) = (py_number(t), py_number(x)) else {
            return Err(fail("`timestamp` and `value` must be numbers"));
        };
        if !t.is_finite() || !x.is_finite() || t < 0.0 {
            return Err(fail("`timestamp` and `value` must be finite"));
        }
        if !seen.insert(t as i64) {
            return Err(fail("duplicate timestamp"));
        }
    }
    Ok(())
}

fn f64s(v: &Py) -> Vec<f64> {
    v.as_list().iter().filter_map(|x| x.as_f64()).collect()
}

fn three(v: Option<&Py>, what: &str) -> Result<[f64; 3], Failure> {
    let x = v.map(f64s).unwrap_or_default();
    x.try_into()
        .map_err(|_| Failure::Config(format!("`{what}` must list three numbers")))
}

fn str_of(v: &Py, k: &str) -> Result<String, Failure> {
    v.get(k)
        .map(|s| s.to_py_string())
        .ok_or_else(|| Failure::Config(format!("study entry is missing `{k}`")))
}

fn study_sources(r: &Replay) -> Vec<String> {
    let mut out = vec![r.btc_source()];
    let mut push = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    for sect in ["confirm", "current"] {
        for c in r
            .study
            .get(sect)
            .and_then(|s| s.get("coins"))
            .map(|c| c.as_list())
            .unwrap_or(&[])
        {
            if let Some(s) = c.get("source") {
                push(s.to_py_string());
            }
        }
    }
    for (_, srcs) in r
        .study
        .get("tops")
        .and_then(|t| t.get("coins"))
        .map(|c| c.items())
        .unwrap_or(&[])
    {
        for s in srcs.as_list() {
            push(s.to_py_string());
        }
    }
    if r.study.get("tops").is_some() {
        // the BTC top study reads the long price history and the sentiment index too
        push("coinmetrics:btc_priceusd".into());
        push("fng:history".into());
    }
    out
}

fn cmd_fetch(args: &Args, r: &Replay) -> Result<(), Failure> {
    let mut sources = study_sources(r);
    if let Some(extra) = args.get("sources") {
        for s in extra.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if !sources.iter().any(|x| x == s) {
                sources.push(s.to_string());
            }
        }
    }
    let now = now_epoch(args)?;
    for src in &sources {
        let (venue, sym) = src.split_once(':').unwrap_or((src.as_str(), ""));
        let path = r.file_for(src);
        let shown = |n: usize, rows: &[Py]| {
            let d = |r: &Py| {
                r.as_list()
                    .first()
                    .map(|x| x.to_py_string())
                    .unwrap_or_default()
            };
            format!(
                "{} {} n={n} {}..{}",
                rungbot_backtest::py::fs(venue, "8"),
                rungbot_backtest::py::fs(sym, "10"),
                rows.first().map(d).unwrap_or_default(),
                rows.last().map(d).unwrap_or_default()
            )
        };
        if path.exists() && !args.has("force") {
            let rows = r.load(src)?;
            let rows = rows.as_list();
            let line = shown(rows.len(), rows);
            println!("{}", line.replacen(" n=", " cached n=", 1));
            continue;
        }
        let got = match venue {
            "binance" => history::binance_daily_ohlc(sym, 1_501_545_600_000),
            "gate" => history::gate_daily_ohlc(sym, now),
            "kucoin" => history::kucoin_daily_ohlc(sym, now),
            "coinmetrics" => {
                let v = history::coinmetrics_btc().map_err(Failure::Prices)?;
                write(&path, &v.json(None))?;
                println!("{} {} n={}", venue, sym, v.as_list().len());
                continue;
            }
            "fng" => {
                let v = history::fng_history().map_err(Failure::Prices)?;
                write(&path, &v.json(None))?;
                println!("{} {} n={}", venue, sym, v.as_list().len());
                continue;
            }
            other_venue => Err(format!(
                "no fetcher for {other_venue}; put the cache at {}",
                path.display()
            )),
        };
        match got {
            Ok(rows) => {
                write(&path, &Py::List(rows.clone()).json(None))?;
                println!("{}", shown(rows.len(), &rows));
            }
            Err(e) => println!(
                "{} {} FAIL {e}",
                rungbot_backtest::py::fs(venue, "8"),
                rungbot_backtest::py::fs(sym, "10")
            ),
        }
    }
    Ok(())
}

fn alt_coins(r: &Replay) -> Result<Vec<AltCoin>, Failure> {
    r.need("confirm")?
        .get("coins")
        .map(|c| c.as_list())
        .unwrap_or(&[])
        .iter()
        .map(|c| {
            let rung1 = c
                .get("rung1")
                .map(f64s)
                .filter(|v| v.len() == 2)
                .map(|v| (v[0], v[1]));
            Ok(AltCoin {
                sym: str_of(c, "sym")?,
                source: str_of(c, "source")?,
                depths: three(c.get("depths"), "confirm.coins[].depths")?,
                weights: three(c.get("weights"), "confirm.coins[].weights")?,
                rung1,
            })
        })
        .collect()
}

fn tops_series(r: &Replay) -> Result<Vec<(String, Series)>, Failure> {
    let mut out = Vec::new();
    for (sym, srcs) in r
        .need("tops")?
        .get("coins")
        .map(|c| c.items())
        .unwrap_or(&[])
    {
        let mut sources = Vec::new();
        for s in srcs.as_list() {
            let s = s.to_py_string();
            if r.file_for(&s).exists() {
                let name = s.split(':').next().unwrap_or("").to_string();
                sources.push((name, r.bars(&s)?));
            }
        }
        out.push((sym.to_py_string(), Series::merge(&sources)));
    }
    Ok(out)
}

fn utc_minute(epoch: i64) -> String {
    let (y, m, d, h, mi, _) = time::civil(epoch as f64);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02} UTC")
}

fn cmd_replay(args: &Args) -> Result<(), Failure> {
    let study = args.pos.get(1).map(String::as_str).unwrap_or("");
    if study == "example" {
        print!("{STUDY_EXAMPLE}");
        return Ok(());
    }
    let r = Replay::new(args)?;
    let loader = |src: &str| r.bars(src).unwrap_or_default();
    match study {
        "fetch" => cmd_fetch(args, &r),
        "btc-confirm" => {
            let btc = Btc::new(&r.bars(&r.btc_source())?);
            let variants: Vec<String> = args
                .get("variants")
                .unwrap_or("nobreadth,btcbreadth")
                .split(',')
                .map(|s| s.trim().to_string())
                .collect();
            let v: Vec<&str> = variants.iter().map(String::as_str).collect();
            let recent = match args.get("recent-from") {
                Some(d) => d.to_string(),
                None => btc.dates[btc.dates.len().saturating_sub(25)].clone(),
            };
            let (out, docs) = btc_confirm::report(&btc, &v, &default_shapes(), &recent);
            for (name, doc) in &docs {
                r.save(&format!("replay_{name}.json"), doc, 1)?;
            }
            print!("{out}");
            Ok(())
        }
        "btc-confirm-analysis" => {
            let btc = Btc::new(&r.bars(&r.btc_source())?);
            let doc = r.doc(
                "replay_nobreadth.json",
                "rungbot backtest replay btc-confirm",
            )?;
            let tranche = flag_f(args, "tranche", "RUNGBOT_BT_TRANCHE_USD")?
                .or_else(|| r.study.get("tranche_usd").and_then(|v| v.as_f64()))
                .unwrap_or(1000.0);
            let (out, analysis) = btc_confirm_analysis::run(&btc, &doc, tranche);
            r.save("analysis.json", &analysis, 1)?;
            print!("{out}");
            Ok(())
        }
        "alt-confirm" => {
            let coins = alt_coins(&r)?;
            let btc = r.bars(&r.btc_source())?;
            let (out, results) = alt_confirm::run(&btc, &coins, &loader);
            let p = r.save("results.json", &results, 1)?;
            print!("{out}");
            println!("\nwrote {}", p.display());
            Ok(())
        }
        "alt-sweep" => {
            let results = r.doc("results.json", "rungbot backtest replay alt-confirm")?;
            print!(
                "{}",
                alt_confirm::profile_sweep(&results, &alt_confirm::default_profiles())
            );
            Ok(())
        }
        "alt-current" => {
            let cur = r.need("current")?;
            let coins = cur
                .get("coins")
                .map(|c| c.as_list())
                .unwrap_or(&[])
                .iter()
                .map(|c| {
                    Ok(LiveRungs {
                        sym: str_of(c, "sym")?,
                        source: str_of(c, "source")?,
                        rungs: c.get("rungs").map(f64s).unwrap_or_default(),
                        spot: c.get("spot").and_then(|v| v.as_f64()).unwrap_or(f64::NAN),
                    })
                })
                .collect::<Result<Vec<_>, Failure>>()?;
            print!(
                "{}",
                alt_confirm::current(
                    &coins,
                    &loader,
                    &str_of(cur, "last_bear_close")?,
                    &str_of(cur, "confirmed")?
                )
            );
            Ok(())
        }
        "btc-top" => {
            let cutoff = args.get("cutoff").map(str::to_string);
            let bars = r.bars(&r.btc_source())?;
            // the last candle is today's partial unless a cutoff says otherwise
            let binance: Vec<(String, f64)> = match &cutoff {
                Some(c) => bars
                    .iter()
                    .filter(|b| b.date.as_str() < c.as_str())
                    .map(|b| (b.date.clone(), b.close))
                    .collect(),
                None => bars[..bars.len().saturating_sub(1)]
                    .iter()
                    .map(|b| (b.date.clone(), b.close))
                    .collect(),
            };
            let inputs = btc_top::Inputs {
                binance,
                coinmetrics: r.coinmetrics()?,
                fng: r.fng()?,
            };
            let (out, doc) = btc_top::run(&inputs);
            r.save("btc_top_results.json", &doc, 1)?;
            print!("{out}");
            Ok(())
        }
        "alt-top" => {
            let btc = Series::merge(&[("binance".into(), r.bars(&r.btc_source())?)]);
            let coins = tops_series(&r)?;
            let (out, doc) = alt_top::run(&Ladder::default(), &btc, &coins);
            r.save("alt_top_results.json", &doc, 1)?;
            print!("{out}");
            Ok(())
        }
        "sellpolicy" => {
            let alt_results = r.doc("alt_top_results.json", "rungbot backtest replay alt-top")?;
            let btc_results = r.doc("btc_top_results.json", "rungbot backtest replay btc-top")?;
            let coins = tops_series(&r)?;
            let alt = |sym: &str| {
                coins
                    .iter()
                    .find(|(s, _)| s == sym)
                    .map(|(_, s)| Closes {
                        d: s.d.clone(),
                        c: s.c.clone(),
                    })
                    .unwrap_or_default()
            };
            let mut merged = std::collections::BTreeMap::new();
            // the early BTC history is optional here, but a cache that is there must hold
            if r.file_for("coinmetrics:btc_priceusd").exists() {
                for (d, v) in r.coinmetrics()? {
                    merged.insert(d, v);
                }
            }
            for b in r.bars(&r.btc_source())? {
                merged.insert(b.date, b.close);
            }
            let btc = Closes {
                d: merged.keys().map(|d| data::day_num(d)).collect(),
                c: merged.values().copied().collect(),
            };
            let (out, doc) = sellpolicy_replay::run(&alt_results, &btc_results, &alt, &btc);
            let p = r.save("sellpolicy_replay.json", &doc, 1)?;
            print!("{out}");
            println!("\nwritten {}", p.display());
            Ok(())
        }
        "microstate" => {
            let coins = r
                .need("microstate")?
                .get("coins")
                .map(|c| c.as_list())
                .unwrap_or(&[])
                .iter()
                .map(|c| {
                    let pairs = |k: &str| -> Vec<(Py, Py)> {
                        c.get(k)
                            .map(|l| {
                                l.as_list()
                                    .iter()
                                    .filter(|p| p.as_list().len() >= 2)
                                    .map(|p| (p.as_list()[0].clone(), p.as_list()[1].clone()))
                                    .collect()
                            })
                            .unwrap_or_default()
                    };
                    Ok(Watch {
                        sym: str_of(c, "sym")?,
                        venue: str_of(c, "venue")?,
                        pair: str_of(c, "pair")?,
                        orders: Orders {
                            rungs: pairs("rungs"),
                            sells: pairs("sells"),
                            cost: c.get("cost").cloned().unwrap_or(Py::None),
                        },
                    })
                })
                .collect::<Result<Vec<_>, Failure>>()?;
            let (table, doc, notes) =
                microstate::run(&coins, &utc_minute(now_epoch(args)?), &history::LiveFeed)
                    .map_err(Failure::Prices)?;
            eprint!("{notes}");
            r.save("microstate.json", &doc, 2)?;
            print!("{table}");
            Ok(())
        }
        "" => Err(other(format!("which study?\n\n{USAGE}"))),
        s => Err(other(format!("unknown study {s:?}\n\n{USAGE}"))),
    }
}

pub fn run(args: &Args) -> Result<(), Failure> {
    let sub = args.pos.first().map(String::as_str).unwrap_or("");
    match sub {
        "" | "help" => {
            print!("{USAGE}");
            Ok(())
        }
        "invariants" => cmd_invariants(),
        "replay" => cmd_replay(args),
        "window" | "sweep" | "monthly" => {
            let cfg = crate::load_config(args)?;
            match sub {
                "window" => cmd_window(args, &cfg),
                "sweep" => cmd_sweep(args, &cfg),
                _ => cmd_monthly(args, &cfg),
            }
        }
        other_sub => Err(other(format!("unknown backtest {other_sub:?}\n\n{USAGE}"))),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn history_notes_name_a_series_that_ends_early() {
        let day = 86_400;
        let mk = |s: &str, n: i64| {
            (
                s.to_string(),
                (0..n)
                    .map(|d| (d * day, 1.0 + d as f64))
                    .collect::<Vec<_>>(),
            )
        };
        let h = History(vec![mk("AAA", 10), mk("BBB", 5)]);
        assert_eq!(
            history_notes(&h),
            vec!["note: history BBB ends 1970-01-05, 5 day(s) before the others; the replay has no price for it after that"]
        );
    }

    #[test]
    fn history_notes_name_a_gap_by_day() {
        let day = 86_400;
        let h = History(vec![(
            "AAA".to_string(),
            [0, 1, 2, 3, 10, 11, 12]
                .iter()
                .map(|d| (d * day, 1.0 + *d as f64))
                .collect(),
        )]);
        assert_eq!(
            history_notes(&h),
            vec!["note: history AAA has no points between 1970-01-04 and 1970-01-11"]
        );
    }

    use super::*;

    fn args(argv: &[&str]) -> Args {
        let v: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        Args::parse(&v).expect("parses")
    }

    #[test]
    fn backtest_takes_positional_words_and_value_flags() {
        let a = args(&[
            "backtest", "replay", "alt-top", "--out", "/x", "--days", "90",
        ]);
        assert_eq!(a.pos, ["replay", "alt-top"]);
        assert_eq!(a.get("out"), Some("/x"));
        assert_eq!(a.get("days"), Some("90"));
        // other commands still refuse stray words
        let v: Vec<String> = ["plan", "oops"].iter().map(|s| s.to_string()).collect();
        assert!(Args::parse(&v).is_err());
    }

    #[test]
    fn the_example_study_carries_every_section_the_replays_read() {
        let r = Replay {
            cache: PathBuf::from("/nonexistent"),
            out: PathBuf::from("/nonexistent"),
            study: loads(STUDY_EXAMPLE).expect("the example study parses"),
        };
        let coins = alt_coins(&r).ok().expect("confirm coins");
        assert_eq!(coins.len(), 2);
        assert_eq!(coins[0].rung1, Some((60000.0, 65000.0)));
        for key in ["current", "tops", "microstate"] {
            assert!(r.need(key).is_ok(), "example lacks {key}");
        }
        let sources = study_sources(&r);
        assert_eq!(
            sources,
            [
                "binance:BTCUSDT",
                "binance:ETHUSDT",
                "coinmetrics:btc_priceusd",
                "fng:history"
            ]
        );
        assert_eq!(
            r.file_for("llama:osmosis"),
            PathBuf::from("/nonexistent/llama_osmosis.json")
        );
    }

    #[test]
    fn the_utc_minute_matches_the_reference_stamp() {
        assert_eq!(utc_minute(1_788_000_000), "2026-08-29 10:40 UTC");
    }

    /// The monthly verdict mail, against the reference's own request (frozen from its
    /// sender on synthetic addresses and key): the same Resend URL, method, timeout,
    /// auth and content type, and the JSON body byte for byte, for every monthly case.
    /// The subject and body are the reference's (its dry-run text); that this runtime
    /// builds the same text is `rungbot-backtest`'s monthly golden.
    #[test]
    fn the_monthly_mail_is_the_reference_request_byte_for_byte() {
        let p =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/monthly_mail.json");
        let Ok(text) = std::fs::read_to_string(&p) else {
            return; // not shipped in the published crate
        };
        let mut g: serde_json::Value = serde_json::from_str(&text).unwrap();
        let s = |v: &serde_json::Value| v.as_str().unwrap().to_string();
        let email = rungbot_notify::EmailConfig::new(s(&g["from"]), s(&g["to"]));
        // RUNGBOT_BLESS=1 writes each case's request body as this implementation builds it
        // (after tools/synthetic_fixtures.py --sync-mail copied the monthly subjects and bodies)
        if std::env::var_os("RUNGBOT_BLESS").is_some() {
            let key = s(&g["key"]);
            for c in g["cases"].as_array_mut().unwrap() {
                let msg = rungbot_notify::EmailMessage::text(s(&c["subject"]), s(&c["body"]));
                c["request"]["body"] = email.request(&msg, &key).body.into();
            }
            let mut out = Vec::new();
            let fmt = serde_json::ser::PrettyFormatter::with_indent(b" ");
            let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
            serde::Serialize::serialize(&g, &mut ser).unwrap();
            std::fs::write(&p, String::from_utf8(out).unwrap() + "\n").unwrap();
        }
        for c in g["cases"].as_array().unwrap() {
            let msg = rungbot_notify::EmailMessage::text(s(&c["subject"]), s(&c["body"]));
            let req = email.request(&msg, &s(&g["key"]));
            let want = &c["request"];
            let name = s(&c["name"]);
            assert_eq!(req.url, s(&want["url"]), "{name}");
            assert_eq!(req.body, s(&want["body"]), "{name}: body");
            assert_eq!(req.timeout_s, want["timeout_s"].as_u64().unwrap(), "{name}");
            let h = |k: &str| {
                req.headers
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(k))
                    .map(|(_, v)| v.clone())
            };
            assert_eq!(h("authorization"), Some(s(&want["authorization"])));
            assert_eq!(h("content-type"), Some(s(&want["content_type"])));
            assert!(h("user-agent").is_some_and(|u| !u.is_empty()));
            assert_eq!(req.headers.len(), 3, "{name}: {:?}", req.headers);
            // The script mails text only, and the preview prints what it would send.
            assert!(!req.body.contains("\"html\""));
            let report = rungbot_backtest::monthly::MonthlyReport {
                subject: s(&c["subject"]),
                body: s(&c["body"]),
                expectation: None,
                windows_ok: 0,
            };
            assert_eq!(
                report.dry_run_text(),
                format!(
                    "--- Would send ---\nSubject: {}\n\n{}\n",
                    s(&c["subject"]),
                    s(&c["body"])
                )
            );
        }
        let n = g["windows"].as_array().unwrap().len();
        let sent = &g["script"]["sent"];
        assert_eq!(format!("{}\n", monthly_sent_line(0, n)), s(&sent["stdout"]));
        let failed = &g["script"]["failed"];
        assert_eq!(
            format!("{}\n", monthly_failed_line(true)),
            s(&failed["stderr"])
        );
        assert_eq!(failed["rc"], 1);
    }

    #[test]
    fn spans_read_in_hours_or_in_minutes_below_an_hour() {
        assert_eq!(hours(86_400.0), "24 h");
        assert_eq!(hours(34_200.0), "9.5 h");
        assert_eq!(hours(3_600.0), "1 h");
        assert_eq!(hours(1_200.0), "20 min");
        assert_eq!(hours(5.0), "1 min");
    }
}
