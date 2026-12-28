//! Cross-language parity for the whole 30-minute run, replayed from frozen reference
//! outputs (`tests/golden/run.json`).
//!
//! Each scenario is a sequence of runs over one state directory. A run drives
//! [`run::run_locked`] against scripted venues, tickers, daily closes, a mail
//! capture, and deploy/audit stubs, with the clock fixed, and must reproduce:
//!
//! * stdout and stderr, line for line;
//! * every mail (subject, text and HTML), byte for byte;
//! * the orders and cancels sent to the venues, and the retry sleeps;
//! * the exit code;
//! * every state file afterwards: the decision log, the journal archive and the notice
//!   file byte for byte, the others (journal, ladder state, P&L, stale-order flags,
//!   BTC level, regime cache and history) by value.
//!
//! The knobs reach the run the way the reference read them: as environment variables.
//! The reference's output is normalised before it is frozen: the temp dir prints as
//! `<dir>`, and the four strings that named the reference itself (its name in the
//! error mail and the lock line, its log path, its halt and cancel commands) print as
//! this runtime's. Scenarios that exercise a reference bug ported fixed say so in their
//! `fixed` note, and the frozen state carries the fixed values.
//!
//! The mails are compared without the order tag that ends a line about an order
//! (`[gate @ $0.1 | rung 1]`): the reference had none. [`untagged`] takes it off, and
//! every line that books a fill must have had one.
//!
//! Comparison rules as in `golden.rs`: numbers compare by value, and in objects a `null`
//! equals an absent key.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rungbot_exec::http::VenueError;
use rungbot_exec::reconcile::VenueSource;
use rungbot_exec::run::config::RunConfig;
use rungbot_exec::run::hooks::{AuditHook, AuditReport, DeployHook, HookCtx};
use rungbot_exec::run::market::Market;
use rungbot_exec::run::{self, Deps, Flags, Outbox, RunResult};
use rungbot_exec::store;
use rungbot_exec::venue::{Balance, Limits, ParsedOrder, Venue};
use serde_json::{json, Value};

fn golden() -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/run.json");
    serde_json::from_str(&std::fs::read_to_string(&p).expect("golden file")).expect("json")
}

fn same(a: &Value, b: &Value, at: &str) -> Result<(), String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: BTreeSet<&String> = x
                .iter()
                .chain(y.iter())
                .filter(|(_, v)| !v.is_null())
                .map(|(k, _)| k)
                .collect();
            for k in keys {
                same(
                    x.get(k).unwrap_or(&Value::Null),
                    y.get(k).unwrap_or(&Value::Null),
                    &format!("{at}.{k}"),
                )?;
            }
            Ok(())
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => x
            .iter()
            .zip(y)
            .enumerate()
            .try_for_each(|(i, (p, q))| same(p, q, &format!("{at}[{i}]"))),
        (Value::Number(x), Value::Number(y)) if x.as_f64() == y.as_f64() => Ok(()),
        (x, y) if x == y => Ok(()),
        (x, y) => Err(format!("{at}:\n    reference {x}\n    ours      {y}")),
    }
}

fn text_eq(a: &str, b: &str, at: &str) -> Result<(), String> {
    if a == b {
        return Ok(());
    }
    let (la, lb): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    let i = la
        .iter()
        .zip(&lb)
        .position(|(x, y)| x != y)
        .unwrap_or(la.len().min(lb.len()));
    Err(format!(
        "{at} differs at line {}:\n    reference {:?}\n    ours      {:?}",
        i + 1,
        la.get(i).copied().unwrap_or("<end>"),
        lb.get(i).copied().unwrap_or("<end>")
    ))
}

/// A mail body without the order tag that ends a line or a table cell. A line that says
/// an order filled and has no tag is an error.
fn untagged(body: &str) -> Result<String, String> {
    let end = if body.starts_with('<') { "</td>" } else { "\n" };
    let mut out = Vec::new();
    for part in body.split(end) {
        let tag = part
            .strip_suffix(']')
            .and_then(|p| {
                ["binance", "gate", "revx"]
                    .iter()
                    .filter_map(|v| p.rfind(&format!(" [{v}")))
                    .max()
            })
            // Not a tag when another bracket closes before the end.
            .filter(|at| !part[*at..part.len() - 1].contains(']'));
        let fill = ["BOUGHT ~", "SOLD ~", "FILLED ~", "BUY ~$"];
        if tag.is_none() && fill.iter().any(|w| part.contains(w)) {
            return Err(format!("no order tag on {part:?}"));
        }
        out.push(&part[..tag.unwrap_or(part.len())]);
    }
    Ok(out.join(end))
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn n(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

// ------------------------------------------------------------------ scripted venues

type Calls = Rc<RefCell<Vec<Value>>>;

struct Fake {
    name: &'static str,
    spec: Value,
    calls: Calls,
    seen: RefCell<BTreeMap<String, usize>>,
    fault: Fault,
    dir: PathBuf,
}

/// A fault a regression test injects on top of a scenario's script.
#[derive(Debug, Clone, Default)]
struct Fault {
    /// Panic right after the venue took the order with this client id: the process
    /// dies with the order out and before anything else is written.
    abort_after: Option<String>,
    /// Right after the venue took this client id, the journal can no longer be written.
    jam_after: Option<String>,
    /// The deploy hook panics: it runs after execution and before the run's saves.
    deploy_panics: bool,
    /// Panic on any order placement or cancel that reaches a venue.
    panic_on_write: bool,
    /// Run as `run --dry-run --state-dir`: the shadow run.
    shadow: bool,
    /// Not a fault: send the mails through this notifier instead of capturing them.
    notifier: Option<rungbot_notify::Notifier>,
    /// Run as a plain `--dry-run`, with a venue set that panics when asked for a venue.
    preview: bool,
}

const ABORT: &str = "injected abort after a venue call";

impl Fake {
    fn tripwire(&self, call: &str) {
        assert!(
            !self.fault.panic_on_write,
            "a venue write reached {}: {call}",
            self.name
        );
    }

    fn after_order(&self, cid: &str) {
        if self.fault.jam_after.as_deref() == Some(cid) {
            // A directory where the journal's temp file goes: every write fails.
            std::fs::create_dir_all(self.dir.join("orders-journal.tmp")).unwrap();
        }
        if self.fault.abort_after.as_deref() == Some(cid) {
            panic!("{ABORT}");
        }
    }

    fn err(&self, msg: &str) -> VenueError {
        VenueError::new(self.name, None, msg.to_string())
    }

    fn raised(&self, v: &Value) -> Result<(), VenueError> {
        match v.get("raise") {
            Some(m) => Err(self.err(s(m))),
            None => Ok(()),
        }
    }

    fn lim(&self, pair: &str) -> Result<&Value, VenueError> {
        let v = &self.spec["limits"][pair];
        self.raised(v)?;
        Ok(v)
    }

    fn order(
        &self,
        call: &str,
        pair: &str,
        amount: f64,
        cid: &str,
        default: Value,
    ) -> Result<Value, VenueError> {
        self.tripwire(call);
        self.calls
            .borrow_mut()
            .push(json!({"venue": self.name, "call": call, "pair": pair,
            "amount": amount, "client_id": cid}));
        self.after_order(cid);
        let v = &self.spec[call][cid];
        if v.is_null() {
            return Ok(default);
        }
        self.raised(v)?;
        Ok(v.clone())
    }
}

fn filled_default(prefix: &str, cid: &str) -> Value {
    json!({"order_id": format!("{prefix}-{cid}"), "status": "filled", "filled": true,
           "base_qty": 0.0, "quote": 0.0, "avg_price": null})
}

impl Venue for Fake {
    fn name(&self) -> &'static str {
        self.name
    }
    fn parse_order(&self, raw: &Value) -> Result<ParsedOrder, VenueError> {
        Ok(serde_json::from_value(raw.clone()).unwrap())
    }
    fn order_status(&self, _pair: &str, order_id: &str) -> Result<ParsedOrder, VenueError> {
        let mut v = &self.spec["status"][order_id];
        if v.is_null() {
            return Err(self.err(&format!("no scripted status for {order_id}")));
        }
        if let Some(seq) = v.get("seq").and_then(Value::as_array) {
            let mut seen = self.seen.borrow_mut();
            let k = seen.entry(order_id.to_string()).or_insert(0);
            v = &seq[(*k).min(seq.len() - 1)];
            *k += 1;
        }
        self.raised(v)?;
        Ok(serde_json::from_value(v.clone()).unwrap())
    }
    fn open_orders(&self, pair: &str) -> Result<Vec<ParsedOrder>, VenueError> {
        let v = &self.spec["open"][pair];
        self.raised(v)?;
        Ok(serde_json::from_value(if v.is_null() { json!([]) } else { v.clone() }).unwrap())
    }
    fn cancel(&self, pair: &str, order_id: &str) -> Result<ParsedOrder, VenueError> {
        self.tripwire("cancel");
        self.calls.borrow_mut().push(
            json!({"venue": self.name, "call": "cancel", "pair": pair, "order_id": order_id}),
        );
        self.raised(&self.spec["cancel"][order_id])?;
        Ok(ParsedOrder::default())
    }
    fn balances(&self) -> Result<BTreeMap<String, f64>, VenueError> {
        unimplemented!()
    }
    fn balances_full(&self) -> Result<BTreeMap<String, Balance>, VenueError> {
        let v = &self.spec["balances"];
        self.raised(v)?;
        Ok(serde_json::from_value(if v.is_null() { json!({}) } else { v.clone() }).unwrap())
    }
    fn price(&self, pair: &str) -> Result<f64, VenueError> {
        let v = &self.spec["price"][pair];
        if v.is_null() {
            return Err(self.err(&format!("no price for {pair}")));
        }
        self.raised(v)?;
        Ok(n(v))
    }
    fn limits(&self, pair: &str) -> Result<Limits, VenueError> {
        let v = self.lim(pair)?;
        Ok(Limits {
            min_base: v["min_base"].as_f64().unwrap_or(0.0),
            min_quote: v["min_quote"].as_f64().unwrap_or(0.0),
        })
    }
    fn round_amount(&self, pair: &str, amount: f64) -> Result<f64, VenueError> {
        let step = self.lim(pair)?["step"].as_f64().unwrap_or(0.0);
        Ok(if step > 0.0 {
            (amount / step).floor() * step
        } else {
            amount
        })
    }
    fn round_price(&self, _: &str, p: f64) -> Result<f64, VenueError> {
        Ok(p)
    }
    fn market_buy(&self, pair: &str, quote: f64, cid: Option<&str>) -> Result<Value, VenueError> {
        let cid = cid.unwrap_or("");
        self.order("market_buy", pair, quote, cid, filled_default("M", cid))
    }
    fn market_sell(&self, pair: &str, base: f64, cid: Option<&str>) -> Result<Value, VenueError> {
        let cid = cid.unwrap_or("");
        self.order("market_sell", pair, base, cid, filled_default("S", cid))
    }
    fn limit_buy(&self, _: &str, _: f64, _: f64, _: Option<&str>) -> Result<Value, VenueError> {
        self.tripwire("limit_buy");
        unimplemented!()
    }
    fn limit_sell(
        &self,
        pair: &str,
        base: f64,
        price: f64,
        cid: Option<&str>,
    ) -> Result<Value, VenueError> {
        let cid = cid.unwrap_or("");
        self.tripwire("limit_sell");
        self.calls
            .borrow_mut()
            .push(json!({"venue": self.name, "call": "limit_sell",
            "pair": pair, "amount": base, "price": price, "client_id": cid}));
        self.after_order(cid);
        let v = &self.spec["limit_sell"][cid];
        if v.is_null() {
            return Ok(json!({"order_id": format!("L-{cid}"), "status": "open"}));
        }
        self.raised(v)?;
        Ok(v.clone())
    }
}

struct Fakes(BTreeMap<String, Fake>);

impl VenueSource for Fakes {
    fn venue(&self, exch: &str) -> Result<&dyn Venue, String> {
        self.0
            .get(exch)
            .map(|v| v as &dyn Venue)
            .ok_or_else(|| format!("'{exch}'"))
    }
}

/// A venue set a plain dry run must never ask for a venue.
struct NoVenues;

impl VenueSource for NoVenues {
    fn venue(&self, exch: &str) -> Result<&dyn Venue, String> {
        panic!("a --dry-run preview asked for the {exch} client")
    }
}

struct FakeMarket {
    tickers: Value,
    klines: Value,
}

impl Market for FakeMarket {
    fn ticker(&self, _exch: &str, pair: &str) -> Result<(f64, f64), String> {
        match &self.tickers[pair] {
            Value::Array(a) => Ok((n(&a[0]), n(&a[1]))),
            Value::Object(o) => Err(s(&o["raise"]).to_string()),
            _ => Err(format!("ticker {pair}: not in feed")),
        }
    }
    fn closes(&self, exch: &str, symbol: &str, days: usize) -> Result<Vec<f64>, String> {
        match self.klines[symbol].as_array() {
            Some(a) => {
                let v: Vec<f64> = a.iter().map(n).collect();
                Ok(v[v.len().saturating_sub(days)..].to_vec())
            }
            None if exch == "binance" => Err(format!("binance klines {symbol} -> 500")),
            None => Err(format!("gate candlesticks {symbol} -> 500")),
        }
    }
}

#[derive(Default)]
struct Capture {
    ok: bool,
    mails: RefCell<Vec<Value>>,
    alerts: RefCell<Vec<String>>,
}

impl Outbox for Capture {
    fn email(&self, subject: &str, text: &str, html: Option<&str>) -> bool {
        self.mails
            .borrow_mut()
            .push(json!({"subject": subject, "text": text, "html": html}));
        self.ok
    }
    fn alert(&self, _: &str, text: &str) {
        self.alerts
            .borrow_mut()
            .push(text.chars().take(3900).collect());
    }
}

fn result_of(v: &Value) -> RunResult {
    let o = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    RunResult {
        sym: o("sym"),
        side: o("side"),
        mode: o("mode"),
        hk: b("hk"),
        committed: b("committed"),
        fatal: b("fatal"),
        policy: b("policy"),
        deploy: b("deploy"),
        audit: b("audit"),
        plan: o("plan"),
        done: o("done"),
        skip: o("skip"),
        warn: o("warn"),
        err: o("err"),
        info: o("info"),
        // The scripted deploy and audit lines name no order.
        order: None,
    }
}

struct Deploy(Value, bool);

impl DeployHook for Deploy {
    fn check(&mut self, _: &mut HookCtx, execution: &mut Vec<RunResult>) -> Result<(), String> {
        if self.1 {
            panic!("{ABORT}");
        }
        if self.0.is_null() {
            return Ok(());
        }
        if let Some(e) = self.0.get("raise") {
            return Err(s(e).to_string());
        }
        execution.extend(self.0["results"].as_array().unwrap().iter().map(result_of));
        Ok(())
    }
}

struct Audit(Value);

impl AuditHook for Audit {
    fn run(&mut self, _: &mut HookCtx) -> Option<Result<AuditReport, String>> {
        if self.0.is_null() {
            return Some(Ok(AuditReport {
                ok: true,
                ..Default::default()
            }));
        }
        if let Some(e) = self.0.get("raise") {
            return Some(Err(s(e).to_string()));
        }
        let st = &self.0["state"];
        Some(Ok(AuditReport {
            results: self.0["results"]
                .as_array()
                .unwrap()
                .iter()
                .map(result_of)
                .collect(),
            ok: st["ok"].as_bool().unwrap_or(false),
            findings: st["findings"].as_array().map_or(0, Vec::len),
            checked: st["checked"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| (k.clone(), v.as_i64().unwrap()))
                        .collect()
                })
                .unwrap_or_default(),
        }))
    }
}

// ------------------------------------------------------------------ the replay

const FILES: [(&str, &str); 8] = [
    ("journal", "orders-journal.json"),
    ("ladder", "ladder-state.json"),
    ("pnl", "pnl-ledger.json"),
    ("ttl", "ttl-warned.json"),
    ("notices", "signal-notices.json"),
    ("btc_alert", "btc-alert-state.json"),
    ("regime", "regime-state.json"),
    ("regime_history", "regime-history.json"),
];
const TEXTS: [(&str, &str); 3] = [
    ("decisions", "decisions.jsonl"),
    ("archive", "orders-archive.jsonl"),
    ("notices_text", "signal-notices.json"),
];

/// A scratch directory, removed at the end.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn put(path: &Path, v: &Value) {
    if v.is_null() {
        let _ = std::fs::remove_file(path);
    } else {
        std::fs::write(path, serde_json::to_string_pretty(v).unwrap()).unwrap();
    }
}

fn yaml_for(sc: &Value, dir: &Path) -> String {
    let mut y = format!("state_dir: '{}'\nwatchlist:\n", dir.display());
    for w in sc["watchlist"].as_array().unwrap() {
        y.push_str(&format!("  {}: {}\n", s(&w[0]), s(&w[1])));
    }
    y.push_str("names:\n");
    for (k, v) in sc["names"].as_object().unwrap() {
        y.push_str(&format!("  {k}: \"{}\"\n", s(v)));
    }
    y.push_str("entries:\n");
    for (k, v) in sc["entries"].as_object().unwrap() {
        y.push_str(&format!("  {k}: {}\n", n(v)));
    }
    y.push_str("routing:\n");
    for r in sc["routing"].as_array().unwrap() {
        y.push_str(&format!(
            "  {}: {} {} {}\n",
            s(&r[0]),
            s(&r[1]),
            s(&r[2]),
            s(&r[3])
        ));
    }
    y.push_str("regime_kline_source:\n");
    for (k, v) in sc["kline_source"].as_object().unwrap() {
        y.push_str(&format!("  {k}: {} {}\n", s(&v[0]), s(&v[1])));
    }
    y
}

fn env_for(sc: &Value, dir: &Path, extra: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let d = |f: &str| dir.join(f).display().to_string();
    let mut env: BTreeMap<String, String> = sc["knobs"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), s(v).to_string()))
        .collect();
    for (k, f) in [
        ("ORDER_JOURNAL", "orders-journal.json"),
        ("RUN_LOCK", ".run.lock"),
        ("STATE_PATH", "ladder-state.json"),
        ("TTL_WARN_STATE", "ttl-warned.json"),
        ("PNL_LEDGER", "pnl-ledger.json"),
        ("BTC_ALERT_STATE", "btc-alert-state.json"),
        ("HALT_FILE", "halt"),
        ("DECISIONS_LOG", "decisions.jsonl"),
        ("SIGNAL_NOTICES", "signal-notices.json"),
        ("REGIME_STATE", "regime-state.json"),
        ("FROTH_STATE", "froth-state.json"),
        ("SELL_ARM_FILE", "sell-armed"),
    ] {
        env.insert(k.into(), d(f));
    }
    env.insert("DEPLOY_ALLOC_JSON".into(), sc["alloc"].to_string());
    env.extend(extra.clone());
    env
}

/// A scenario's state directory with its initial files, and its config.
fn setup(sc: &Value, tag: &str) -> (Scratch, String) {
    let name = s(&sc["name"]);
    // Some texts cut at a fixed width after the state dir is named in them, so the
    // scratch dir is kept as short as the reference harness's own.
    // A temp dir named with backslashes stands for Windows (tools/ci/windows.sh): use it.
    let temp = std::env::temp_dir();
    let base = if Path::new("/tmp").is_dir() && !temp.to_string_lossy().contains('\\') {
        PathBuf::from("/tmp")
    } else {
        temp
    };
    let dir = base.join(format!("rr{}-{name}{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let init = &sc["initial"];
    for (k, f) in FILES {
        if let Some(v) = init.get(k) {
            put(&dir.join(f), v);
        }
    }
    if let Some(v) = init.get("froth") {
        put(&dir.join("froth-state.json"), v);
    }
    if let Some(raw) = init.get("ladder_raw").and_then(Value::as_str) {
        std::fs::write(dir.join("ladder-state.json"), raw).unwrap();
    }
    let yaml = yaml_for(sc, &dir);
    (Scratch(dir), yaml)
}

/// What one run did.
struct Ran {
    /// `None` when the run panicked (an injected abort).
    code: Option<Result<i32, String>>,
    out: String,
    err: String,
    mails: Vec<Value>,
    alerts: Vec<String>,
    calls: Vec<Value>,
    sleeps: Vec<f64>,
}

/// Drive one run of a scenario over `dir`, with `fault` injected.
fn drive(sc: &Value, run: &Value, dir: &Path, yaml: &str, at: &str, fault: &Fault) -> Ran {
    let now = n(&run["now"]);
    if let Some(t) = run["touch"].as_object() {
        for (f, on) in t {
            if on.as_bool() == Some(true) {
                std::fs::write(dir.join(f), "").unwrap();
            } else {
                let _ = std::fs::remove_file(dir.join(f));
            }
        }
    }
    if let Some(p) = run["put"].as_object() {
        for (k, f) in FILES {
            if let Some(v) = p.get(k) {
                put(&dir.join(f), v);
            }
        }
        if let Some(v) = p.get("froth") {
            put(&dir.join("froth-state.json"), v);
        }
    }
    let mut extra = BTreeMap::new();
    if run["lock_held"].as_bool() == Some(true) {
        extra.insert("RUN_LOCK_WAIT".to_string(), "0".to_string());
    }
    let env = env_for(sc, dir, &extra);
    let cfg = RunConfig::from_yaml(yaml, &|k| env.get(k).cloned())
        .unwrap_or_else(|e| panic!("{at}: config: {e}"));

    let calls: Calls = Rc::new(RefCell::new(Vec::new()));
    let venues = Fakes(
        [("binance", "binance"), ("gate", "gate"), ("revx", "revx")]
            .into_iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    Fake {
                        name: v,
                        spec: run["venues"][k].clone(),
                        calls: calls.clone(),
                        seen: RefCell::new(BTreeMap::new()),
                        fault: fault.clone(),
                        dir: dir.to_path_buf(),
                    },
                )
            })
            .collect(),
    );
    let market = FakeMarket {
        tickers: run["tickers"].clone(),
        klines: run["klines"].clone(),
    };
    let outbox = Capture {
        ok: run["send_ok"].as_bool().unwrap_or(true),
        ..Default::default()
    };
    let mut deploy = Deploy(run["deploy"].clone(), fault.deploy_panics);
    let mut audit = Audit(run["audit"].clone());
    let sleeps = RefCell::new(Vec::<f64>::new());
    let (mut out, mut err) = (Vec::<u8>::new(), Vec::<u8>::new());
    let flags: Vec<&str> = run["flags"]
        .as_array()
        .map(|a| a.iter().map(s).collect())
        .unwrap_or_default();
    let lock_hold = (run["lock_held"].as_bool() == Some(true)).then(|| {
        let l = store::RunLock::acquire(
            &cfg.lock_path(),
            "another writer",
            std::time::Duration::ZERO,
        )
        .unwrap();
        std::fs::write(cfg.lock_path(), "another writer\n").unwrap();
        l
    });
    let code = {
        let clock = || now;
        let sleep = |x: f64| sleeps.borrow_mut().push(x);
        let none = NoVenues;
        let mut deps = Deps {
            venues: if fault.preview {
                &none as &dyn VenueSource
            } else {
                &venues
            },
            market: &market,
            outbox: match &fault.notifier {
                Some(n) => n as &dyn Outbox,
                None => &outbox,
            },
            deploy: &mut deploy,
            audit: &mut audit,
            clock: &clock,
            sleep: &sleep,
            out: &mut out,
            err: &mut err,
        };
        let f = Flags {
            dry_run: flags.contains(&"--dry-run") || fault.shadow || fault.preview,
            verbose: flags.contains(&"--verbose"),
            shadow: fault.shadow,
        };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run::run_locked(&cfg, f, &mut deps)
        }))
        .ok()
    };
    drop(lock_hold);
    let mails = outbox.mails.borrow().clone();
    let alerts = outbox.alerts.borrow().clone();
    let calls = calls.borrow().clone();
    let sleeps = sleeps.borrow().clone();
    Ran {
        code,
        out: String::from_utf8_lossy(&out).into_owned(),
        err: String::from_utf8_lossy(&err).into_owned(),
        mails,
        alerts,
        calls,
        sleeps,
    }
}

fn replay(sc: &Value, failures: &mut Vec<String>) {
    let name = s(&sc["name"]);
    let (scratch, yaml) = setup(sc, "");
    let dir = scratch.0.clone();
    let dstr = dir.display().to_string();
    for (i, run) in sc["runs"].as_array().unwrap().iter().enumerate() {
        let at = format!("{name}[{i}]");
        let ran = drive(sc, run, &dir, &yaml, &at, &Fault::default());
        let code = ran
            .code
            .unwrap_or_else(|| panic!("{at}: the run panicked"))
            .unwrap_or(1);
        let norm = |t: &str| t.replace(&dstr, "<dir>");
        let mut check = |r: Result<(), String>| {
            if let Err(e) = r {
                failures.push(format!("{at}: {e}"));
            }
        };
        check(same(&run["exit"], &json!(code), "exit"));
        check(text_eq(s(&run["stdout"]), &norm(&ran.out), "stdout"));
        if !run["stderr"].is_null() {
            check(text_eq(s(&run["stderr"]), &norm(&ran.err), "stderr"));
        }
        let mails: Vec<Value> = ran
            .mails
            .iter()
            .map(|m| serde_json::from_str(&norm(&m.to_string())).unwrap())
            .collect();
        let want = run["mails"].as_array().unwrap();
        if want.len() != mails.len() {
            check(Err(format!(
                "mails: reference {} ours {}",
                want.len(),
                mails.len()
            )));
        } else {
            for (j, (a, b)) in want.iter().zip(&mails).enumerate() {
                check(text_eq(
                    s(&a["subject"]),
                    s(&b["subject"]),
                    &format!("mail[{j}].subject"),
                ));
                for part in ["text", "html"] {
                    let at = format!("mail[{j}].{part}");
                    check(untagged(s(&b[part])).and_then(|ours| text_eq(s(&a[part]), &ours, &at)));
                }
                check(same(
                    &json!(a["html"].is_null()),
                    &json!(b["html"].is_null()),
                    "html set",
                ));
            }
        }
        // Everything a run has to say is in its mails.
        check(same(&json!([]), &json!(ran.alerts), "alerts"));
        check(same(
            &run["calls"],
            &Value::Array(ran.calls.clone()),
            "calls",
        ));
        check(same(&run["sleeps"], &json!(ran.sleeps), "sleeps"));
        for (k, f) in FILES {
            let ours = std::fs::read_to_string(dir.join(f))
                .ok()
                .map(|t| {
                    serde_json::from_str::<Value>(&norm(&t)).unwrap_or(json!({"__unreadable__": t}))
                })
                .unwrap_or(Value::Null);
            let mut theirs = run["files"][k].clone();
            if k == "ladder" && theirs.get("__unreadable__").is_some() {
                theirs = json!({"__unreadable__": std::fs::read_to_string(dir.join(f)).unwrap_or_default()});
            }
            check(same(&theirs, &ours, &format!("files.{k}")));
        }
        for (k, f) in TEXTS {
            let ours = std::fs::read_to_string(dir.join(f)).ok().map(|t| norm(&t));
            match (run["texts"][k].as_str(), ours.as_deref()) {
                (None, None) => {}
                (Some(a), Some(b)) => check(text_eq(a, b, &format!("texts.{k}"))),
                (a, b) => check(Err(format!("texts.{k}: reference {a:?} ours {b:?}"))),
            }
        }
    }
}

#[test]
// The reference texts name state files by POSIX path, and some cut at a fixed width.
#[cfg_attr(windows, ignore = "reference texts carry POSIX paths")]
fn the_run_matches_the_reference_on_every_scenario() {
    let _offline = OfflineGuard::set();
    let g = golden();
    let mut failures = Vec::new();
    for sc in g["scenarios"].as_array().unwrap() {
        replay(sc, &mut failures);
    }
    assert!(
        failures.is_empty(),
        "{} mismatch(es):\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
}

/// The replay must never reach the network, whatever a fake forgets.
struct OfflineGuard;

impl OfflineGuard {
    fn set() -> OfflineGuard {
        std::env::set_var("RUNGBOT_OFFLINE", "1");
        OfflineGuard
    }
}

/// A local HTTP server that takes every POST and hands its JSON body to the receiver.
fn sink() -> (String, std::sync::mpsc::Receiver<Value>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/x", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = BufReader::new(conn.unwrap());
            let mut len = 0;
            loop {
                let mut line = String::new();
                conn.read_line(&mut line).unwrap();
                let line = line.trim().to_ascii_lowercase();
                if let Some(v) = line.strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                if line.is_empty() {
                    break;
                }
            }
            let mut body = vec![0; len];
            conn.read_exact(&mut body).unwrap();
            // Handed over before the answer, so it is there once the send returns.
            if tx.send(serde_json::from_slice(&body).unwrap()).is_err() {
                return;
            }
            conn.get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
        }
    });
    (url, rx)
}

/// Fills, sell-policy switches and bull-policy sells arrive over HTTP with venue, price
/// and note: by email when it is set, at the webhook when it is not.
#[test]
#[cfg_attr(windows, ignore = "reference texts carry POSIX paths")]
fn the_alerts_arrive_by_email_or_at_the_webhook() {
    const NAME: &str = "the_alerts_arrive_by_email_or_at_the_webhook";
    const CHILD: &str = "RUNGBOT_TEST_ALERTS_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // The other tests of this process keep the network off, so the sends to
        // 127.0.0.1 happen in a process of their own.
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture"])
            .env(CHILD, "1")
            .env("RESEND_API_KEY", "test-key")
            .env_remove("RUNGBOT_OFFLINE")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && text.contains("1 passed"),
            "{text}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let g = golden();
    for channel in ["email", "webhook"] {
        let (url, rx) = sink();
        let notify = match channel {
            "email" => json!({"email": {"from": "a@example.com", "to": "b@example.com",
                                        "endpoint": url}}),
            _ => json!({"webhook": {"url": url}}),
        };
        let fault = Fault {
            notifier: Some(serde_json::from_value(notify).unwrap()),
            ..Default::default()
        };
        let mut all = String::new();
        for name in [
            "sell_policy",
            "sell_ladder",
            "dip_executed",
            "hooks_async_errors",
        ] {
            let sc = g["scenarios"]
                .as_array()
                .unwrap()
                .iter()
                .find(|sc| s(&sc["name"]) == name)
                .unwrap();
            let (scratch, yaml) = setup(sc, &format!("-{channel}"));
            let dstr = scratch.0.display().to_string();
            for (i, run) in sc["runs"].as_array().unwrap().iter().enumerate() {
                let at = format!("{channel} {name}[{i}]");
                drive(sc, run, &scratch.0, &yaml, &at, &fault);
                let got: Vec<Value> = rx.try_iter().collect();
                let want = run["mails"].as_array().unwrap();
                assert_eq!(got.len(), want.len(), "{at}: {got:?}");
                for (a, b) in want.iter().zip(&got) {
                    assert_eq!(s(&a["subject"]), s(&b["subject"]), "{at}");
                    let text = s(&b["text"]).replace(&dstr, "<dir>");
                    text_eq(s(&a["text"]), &untagged(&text).unwrap(), &at).unwrap();
                    match channel {
                        "email" => assert_eq!(a["html"].is_null(), b["html"].is_null(), "{at}"),
                        _ => assert_eq!(b["source"], json!("rungbot"), "{at}"),
                    }
                    all.push_str(&text);
                }
            }
        }
        for want in [
            "BOUGHT ~50 AAA (~$50.00); LIMIT SELL placed @ $1.15115 [revx @ $1 | rung 1]",
            "BUY ~$50.00 placed, awaiting fill; limit sell pairs once the fill reconciles [revx @ ~$1 | rung 1]",
            "BUY FILLED ~12 AAA (~$12.00); LIMIT SELL placed @ $1.15115 [revx @ $1 | rung 1]",
            "SOLD ~33.33 AAA (~$49.99); realized +8.84 USD (+21.5%) [revx @ $1.4999 | rung 1]",
            "SOLD ~20 AAA (~$112.00); realized +87.31 USD (+353.6%) [revx @ $5.6 | 4x over cost: tranche 1/4]",
            "SELL POLICY: BULL rules now govern sells",
            "SELL POLICY: ladder",
        ] {
            assert!(all.contains(want), "{channel}: no {want:?} in\n{all}");
        }
    }
}

/// The documented example under contrib/ loads, and says what it says.
#[test]
fn the_example_config_loads() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contrib/rungbot-run.example.yaml");
    let Ok(text) = std::fs::read_to_string(&p) else {
        return; // not shipped in the published crate
    };
    let c = RunConfig::from_yaml(&text, &|_| None).unwrap();
    assert_eq!(c.trade_mode, "live");
    assert!(c.live_trading_enabled);
    assert_eq!(c.bands_for("AAA"), (15.0, 7.0));
    assert_eq!(c.sell_giveback["AAA"], 30.0);
    assert_eq!(c.sell_trail_arm["AAA"], 3.0);
    assert_eq!(c.sell_no_tranche, vec!["BBB"]);
    assert_eq!(c.sell_tranches, vec![4.0, 8.0, 16.0, 32.0]);
    assert_eq!(
        c.deploy_alloc,
        vec![("AAA".into(), 3.0), ("BBB".into(), 1.0)]
    );
    assert_eq!(c.route("BBB").unwrap().pair, "BBB_USDT");
    assert_eq!(c.regime_kline_source["AAA/USD"].1, "AAAUSDT");
    assert_eq!(c.deploy_zones["AAA"].weights, vec![30.0, 40.0, 30.0]);
    assert_eq!(c.btc_alert_usd, 50000.0);
    assert!(!c.halt_file.to_string_lossy().contains('~'));
    assert_eq!(c.trail_tp, "off");
    let d = rungbot_exec::dashboard::DashConfig::from_run_env(&c, &|_| None).unwrap();
    assert!(!d.deploy);
    assert_eq!(d.coingecko_id("BBB"), Some("bbb-coin"));
    assert_eq!(
        d.scenarios.ath[0],
        ("AAA".into(), 12.5, "2021-04-01".into())
    );
    assert_eq!(d.wallets.list.len(), 3);
    assert_eq!(d.wallets.trail_only, vec!["BBB"]);
    assert!(matches!(
        &d.wallets.list[1].1,
        rungbot_exec::dashboard::WalletSpec::Vault { legs, unbond_days: 21, .. } if legs.len() == 1
    ));
    assert_eq!(c.deploy, "off");
    let n: rungbot_notify::Notifier = serde_json::from_value(c.notify.clone()).unwrap();
    assert!(n.email.is_some() && c.retired.is_empty());
}

// ------------------------------------------------------------------ injected faults

/// Replay runs `0..k` of a scenario as recorded, then run `k` with `fault`.
fn with_fault(name: &str, k: usize, fault: Fault) -> (Scratch, Ran) {
    let _offline = OfflineGuard::set();
    let g = golden();
    let sc = g["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .find(|sc| s(&sc["name"]) == name)
        .unwrap_or_else(|| panic!("no scenario {name}"))
        .clone();
    // One directory per fault: the tests run side by side.
    let tag = format!(
        "-f{k}-{}-{}-{}",
        fault.abort_after.as_deref().unwrap_or("x"),
        fault.jam_after.as_deref().unwrap_or("x"),
        fault.deploy_panics
    );
    let (scratch, yaml) = setup(&sc, &tag);
    let runs = sc["runs"].as_array().unwrap();
    for (i, run) in runs[..k].iter().enumerate() {
        let at = format!("{name}[{i}]");
        let r = drive(&sc, run, &scratch.0, &yaml, &at, &Fault::default());
        assert!(matches!(r.code, Some(Ok(_))), "{at}: the setup run failed");
    }
    let at = format!("{name}[{k}]");
    let ran = drive(&sc, &runs[k], &scratch.0, &yaml, &at, &fault);
    (scratch, ran)
}

fn on_disk(dir: &Path, file: &str) -> Value {
    std::fs::read_to_string(dir.join(file))
        .map(|t| serde_json::from_str(&t).unwrap())
        .unwrap_or(Value::Null)
}

/// A process that dies right after a venue took an order must find that order in the
/// journal on disk: the paired sell after a market buy, the paired sell of a fill booked
/// by reconcile, and a repriced sell.
#[test]
fn every_limit_sell_is_on_disk_before_the_venue_sees_it() {
    for (name, k, cid) in [
        ("dip_executed", 0, "csAAAs976667r1"),
        ("hooks_async_errors", 1, "csAAAs976668r1d"),
        ("dip_executed", 1, "csAAAs976667r1u76668"),
        ("dip_executed", 0, "csAAAb976667r1"),
    ] {
        let fault = Fault {
            abort_after: Some(cid.into()),
            ..Default::default()
        };
        let (scratch, ran) = with_fault(name, k, fault);
        assert!(ran.code.is_none(), "{name}[{k}]: the abort did not fire");
        let j = on_disk(&scratch.0, "orders-journal.json");
        assert_eq!(
            j[cid]["status"],
            json!("pending"),
            "{name}[{k}]: {cid} not on disk before the venue call: {j}"
        );
    }
}

/// A journal write that fails after a fill: the run does not abort. It reports a fatal
/// error by mail, places nothing more (not the paired sell, not the next buy), and still
/// saves the ladder state with its cap counters.
#[test]
fn a_journal_write_failing_after_a_fill_stops_placing_but_saves_the_rest() {
    let fault = Fault {
        jam_after: Some("csAAAb976667r1".into()),
        ..Default::default()
    };
    let (scratch, ran) = with_fault("hooks_async_errors", 0, fault);
    assert!(
        matches!(ran.code, Some(Ok(1))),
        "want exit 1, got {:?}\n{}",
        ran.code,
        ran.err
    );
    let placed: Vec<&str> = ran
        .calls
        .iter()
        .map(|c| c["client_id"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(placed, ["csAAAb976667r1"], "nothing after the failed write");
    assert!(
        ran.mails
            .iter()
            .any(|m| s(&m["text"]).contains("journal write failed")),
        "no error mail: {:?}",
        ran.mails
    );
    let ladder = on_disk(&scratch.0, "ladder-state.json");
    assert_eq!(ladder["_daily"]["orders"], json!(1), "{ladder}");
    assert_eq!(
        ladder["_daily"]["notional"].as_f64(),
        Some(50.0),
        "{ladder}"
    );
}

/// The same after a market sell: the realized P&L of the sell is on disk.
#[test]
fn a_journal_write_failing_after_a_sell_still_saves_its_pnl() {
    let fault = Fault {
        jam_after: Some("mcsAAAs976667r1".into()),
        ..Default::default()
    };
    let (scratch, ran) = with_fault("sell_ladder", 0, fault);
    assert!(
        matches!(ran.code, Some(Ok(1))),
        "{:?}\n{}",
        ran.code,
        ran.err
    );
    let pnl = on_disk(&scratch.0, "pnl-ledger.json");
    assert_eq!(pnl.as_array().map(Vec::len), Some(1), "{pnl}");
    assert_eq!(pnl[0]["sym"], json!("AAA"));
    let ladder = on_disk(&scratch.0, "ladder-state.json");
    assert_eq!(ladder["_daily"]["orders"], json!(1), "{ladder}");
    assert!(ran
        .mails
        .iter()
        .any(|m| s(&m["text"]).contains("journal write failed")));
}

/// The P&L ledger is written right after the sell, not at the end of the run: a
/// process that dies later in the run (here in the deploy layer) keeps the record.
#[test]
fn the_pnl_ledger_is_on_disk_right_after_the_sell() {
    let fault = Fault {
        deploy_panics: true,
        ..Default::default()
    };
    let (scratch, ran) = with_fault("sell_ladder", 0, fault);
    assert!(ran.code.is_none(), "the deploy hook did not run");
    let g = golden();
    let want = g["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .find(|sc| s(&sc["name"]) == "sell_ladder")
        .unwrap()["runs"][0]["files"]["pnl"]
        .clone();
    let got = on_disk(&scratch.0, "pnl-ledger.json");
    same(&want, &got, "pnl").unwrap();
}

// ------------------------------------------------------------------ dry runs never write

/// The writes a golden run sent, as `(call, pair, id)`: the client id of an order; a
/// cancel names the venue's order id, which differs between a simulated order and a
/// scripted one, so it is left out.
fn live_writes(run: &Value) -> Vec<(String, String, String)> {
    run["calls"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|c| {
                    let id = if c["call"] == "cancel" {
                        &Value::Null
                    } else {
                        &c["client_id"]
                    };
                    (
                        s(&c["call"]).to_string(),
                        s(&c["pair"]).to_string(),
                        s(id).to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The `SHADOW venue call pair ... cid=X id=Y` lines of a shadow run.
fn shadow_writes(out: &str) -> Vec<(String, String, String)> {
    out.lines()
        .filter_map(|l| l.strip_prefix("SHADOW "))
        .filter(|l| !l.starts_with(char::is_numeric) && !l.starts_with("run "))
        .filter_map(|l| {
            let w: Vec<&str> = l.split(' ').collect();
            let field = |k: &str| {
                w.iter()
                    .find_map(|x| x.strip_prefix(k))
                    .unwrap_or("")
                    .to_string()
            };
            let id = if w.get(1) == Some(&"cancel") {
                String::new()
            } else {
                field("cid=")
            };
            Some((w.get(1)?.to_string(), w.get(2)?.to_string(), id))
        })
        .collect()
}

/// Every scenario of the run golden, every run in turn, as a shadow run over venues
/// that panic on any placement or cancel. The golden's live runs place market buys,
/// paired and repriced limit sells, retries, cover restores and cancels; the shadow
/// must reach each of those writes, simulate it and send none, and send no mail or
/// alert. On a scenario's first run, where the state is still the golden's, the shadow
/// simulates every write the live run sent, in order.
#[test]
#[cfg_attr(windows, ignore = "reference texts carry POSIX paths")]
fn a_shadow_run_sends_no_venue_write_and_no_mail() {
    let _offline = OfflineGuard::set();
    let g = golden();
    let fault = Fault {
        panic_on_write: true,
        shadow: true,
        ..Default::default()
    };
    let (mut live_total, mut simulated) = (0, 0);
    let mut kinds = BTreeSet::new();
    for sc in g["scenarios"].as_array().unwrap() {
        let name = s(&sc["name"]);
        let (scratch, yaml) = setup(sc, "-shadow");
        for (i, run) in sc["runs"].as_array().unwrap().iter().enumerate() {
            let at = format!("{name}[{i}]");
            let ran = drive(sc, run, &scratch.0, &yaml, &at, &fault);
            // `Err` is a run that refused to start (an unreadable state file), not a panic.
            assert!(
                ran.code.is_some(),
                "{at}: the shadow run panicked\n{}",
                ran.err
            );
            assert!(ran.calls.is_empty(), "{at}: {:?}", ran.calls);
            assert!(ran.mails.is_empty(), "{at}: a mail was sent");
            assert!(ran.alerts.is_empty(), "{at}: an alert was sent");
            let live = live_writes(run);
            let sim = shadow_writes(&ran.out);
            if run["lock_held"].as_bool() != Some(true) {
                assert!(
                    ran.out.contains("venue write(s) simulated, none sent"),
                    "{at}: {}",
                    ran.out
                );
            }
            let golden_dry = run["flags"]
                .as_array()
                .is_some_and(|f| f.iter().any(|x| x == "--dry-run"));
            if i == 0 && !golden_dry {
                // The shadow answers every order as accepted (a market order filled), so
                // it can go further than a live run whose venue refused or delayed one:
                // the live writes are a subsequence of the simulated ones.
                let mut it = sim.iter();
                assert!(
                    live.iter().all(|w| it.any(|x| x == w)),
                    "{at}: the first run's writes\n live {live:?}\n shadow {sim:?}"
                );
            }
            live_total += live.len();
            simulated += sim.len();
            kinds.extend(sim.into_iter().map(|w| w.0));
        }
    }
    assert!(live_total > 0 && simulated > 0, "{live_total} {simulated}");
    for k in ["market_buy", "limit_sell", "cancel"] {
        assert!(kinds.contains(k), "no scenario reached {k}: {kinds:?}");
    }
}

/// A plain `--dry-run` never even asks for a venue client, and sends nothing.
#[test]
#[cfg_attr(windows, ignore = "reference texts carry POSIX paths")]
fn a_dry_run_preview_never_touches_a_venue() {
    let _offline = OfflineGuard::set();
    let g = golden();
    let fault = Fault {
        panic_on_write: true,
        preview: true,
        ..Default::default()
    };
    for sc in g["scenarios"].as_array().unwrap() {
        let name = s(&sc["name"]);
        let (scratch, yaml) = setup(sc, "-preview");
        for (i, run) in sc["runs"].as_array().unwrap().iter().enumerate() {
            let at = format!("{name}[{i}]");
            // What the scenario itself puts in place before the run is not the run's doing.
            let before: Vec<(String, Option<String>)> = FILES
                .iter()
                .filter(|(k, _)| run["put"].get(*k).is_none())
                .map(|(_, f)| {
                    (
                        f.to_string(),
                        std::fs::read_to_string(scratch.0.join(f)).ok(),
                    )
                })
                .collect();
            let ran = drive(sc, run, &scratch.0, &yaml, &at, &fault);
            assert!(
                ran.code.is_some(),
                "{at}: the preview panicked\n{}",
                ran.err
            );
            assert!(ran.calls.is_empty() && ran.mails.is_empty() && ran.alerts.is_empty());
            for (f, was) in before {
                if f == "regime-state.json" || f == "regime-history.json" {
                    continue; // the market cache, read-only on venues
                }
                assert_eq!(
                    std::fs::read_to_string(scratch.0.join(&f)).ok(),
                    was,
                    "{at}: a preview changed {f}"
                );
            }
        }
    }
}
