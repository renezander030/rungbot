<p align="center">
  <img src="https://raw.githubusercontent.com/renezander030/rungbot/master/assets/rungbot-logo.png" alt="rungbot" width="640">
</p>

# rungbot

A dip-buy / take-profit **ladder** for spot crypto, on Binance, Gate.io and Revolut X.

```console
$ rungbot plan
rungbot plan — 2026-09-21T06:47:31+00:00
bands 10/5 · core 20% · window 24h · knife floor -50% · trail off

BUY — nothing crossed a new dip rung

SELL — 1 coin(s) crossed a new profit rung
  BTC      +33.8% P&L  ->  rung 5 (+30%)  sell 30% of position   @ 81,640

COIN          PRICE      24H       ENTRY      P&L      TARGET   USED  FLAGS
ETH           2,663    +3.4%           -        -           -     0%
BTC          81,640    +1.5%      61,000   +33.8%      67,100     0%

WHY NOTHING HAPPENED
  ETH     no cost basis, so the sell side cannot be judged
```

**The `rungbot` binary holds no credentials and contains no request-signing code** — a
[test](crates/rungbot/tests/no_keys.rs) greps the shipped source and fails the build if
any appears. It reads public endpoints and tells you what it would do.

Placing orders needs an exchange key, and that lives in a **separate crate and binary**,
[`rungbot-exec`](#execution). Installing the ladder does not install the ability to trade.

## Three regimes, and the ladder is only right in two of them

A market is in one of three states, and the same ladder is not correct in all three.

| | | |
|---|---|---|
| **Bear** | BTC below its 200-day average and the book weak with it | Dip-buying is the job. The circuit breaker and the knife floor exist for this: a coin can fall a long way further than looks possible, and the ladder must stop feeding it. |
| **Chop** | anything in between | Where the ladder is at its best. It buys the dips and sells the rallies of a range that goes nowhere, which is most of the time. |
| **Bull** | BTC above **both** its 100- and 200-day averages, *and* half the watchlist above its own 30-day | Where the ladder is at its worst. It sells a running coin at rung 3 and hands you the rest of the move to watch from the sidelines. |

That last case is why `--steer` exists. In a confirmed bull the sell side passes to a
policy that takes tranches at multiples of cost and trails the peak, instead of harvesting
the move early. In chop and bear the ladder's own sell rungs run, because that is what
they are good at.

```console
$ rungbot regime
market: bull
BTC 81561  sma100 68502  sma200 70593
breadth above 30d SMA: 2/2

    BTC     2/4  above 30d SMA, fresh 30d high
    ETH     2/4  above 30d SMA, fresh 30d high
```

The per-coin line is a four-signal strength read; three of four makes a coin "running",
which is a separate question from what the market as a whole is doing.

A bull is deliberately hard to declare — one coin running is not a bull market, and
calling one early is how you turn off the behaviour that was working.

## Quickstart

```bash
cargo install rungbot

rungbot init                                # writes ~/.config/rungbot/watchlist.yaml
$EDITOR ~/.config/rungbot/watchlist.yaml    # your coins, venues and cost basis
rungbot plan                                # what would I do right now?
rungbot plan --save                         # record that you acted, so rungs don't repeat
```

On a schedule: `*/30 * * * * rungbot plan --save`

Rust 1.85+. No system dependencies.

## Commands

Options that require a value accept `--name value` or `--name=value`, once per option.
A missing or blank value is an error. Presence-only switches take no value: omit a switch
to leave it off. Nested configuration sections must be mappings; integer fields and
timeouts reject fractional or out-of-range values before a command runs. The
`rungbot research` stages follow the same rules: `--json=false` is refused rather than
read as `--json`, and `oppscan`, `theses` and `report` refuse any extra word.

| | |
|---|---|
| `rungbot plan` | what would I do right now? `--save` advances the ladder |
| `rungbot plan --steer` | read the market first, apply the bull sell policy |
| `rungbot plan --notify` | send it to a webhook, or by email |
| `rungbot regime` | bull, chop or bear, and which coins are running |
| `rungbot kpi` | where each coin sits in its own cycle |
| `rungbot research` | what is deeply dislocated and still earns fees |
| `rungbot backtest` | the ladder replayed over history: window, sweep, monthly verdict, studies |
| `rungbot check` | the config, state and notify credentials in one pass; `--online` reads every price |
| `rungbot init` · `rungbot tickers` | starter config · just the prices |

All except `init` take `--json`. `--config PATH` works everywhere; `--state PATH` on `plan`
and `check`. A flag no command knows is refused with the one it most likely meant
(`unknown flag --sav (did you mean --save?)`), and `--help` works on every command.

## Config

```yaml
bands:
  first_pct: 10          # first rung fires at a 10% move
  step_pct: 5            # every further rung, 5% beyond the last

ladder:
  min_core_pct: 20       # never sell below this much of a position
  window_hours: 24       # after acting, a coin is locked to that direction
  buy_floor_pct: 50      # stop dip-buying past a 50% daily drop
  breaker_pct: 40        # freeze dip-buys on a coin 40% underwater…
  breaker_days: 7        # …for 7 straight days

coins:
  BTC:
    venue: binance       # binance BTCUSDT · gate BTC_USDT · revx BTC/USD · coingecko bitcoin
    pair: BTCUSDT
    entry: 61000         # cost basis; omit it and the coin is watched for dips only
  ETH:
    venue: gate
    pair: ETH_USDT
    bands:               # optional per-coin override
      first_pct: 20
      step_pct: 10
```

Every setting has an env override (`RUNGBOT_FIRST_PCT`, …). A value that does not parse
is a hard error. A key no setting reads (`breaker_pc`, `enrty`) is named on stderr with
the key it most likely meant, and `rungbot check` lists every one. Inline `{a: 1}` flow
YAML is not supported; the error says so. A list of numbers is written with commas and no
brackets (`windows: 28, 90, 180`); any other shape is refused.

All four venues are public and unauthenticated. Revolut X returns its whole book in one
request, so any number of Revolut coins costs one call.

## The ladder

A coin's 24h move (buys) and its profit against cost basis (sells) divide into **rungs**.
The first sits at `first_pct`, each further one `step_pct` beyond. Trade size equals move
size: a fresh rung 1 is 10%, a deepening rung 5%, a crash crossing rungs 1+2+3 is 20%.

1. **A rung fires once** — high-water mark; a retrace does not re-fire it.
2. **A 24h directional lock** — once a coin buys it may only keep buying, and vice versa.
3. **A budget that breathes** — each coin's cumulative buy budget is `max(0, 100% + its own P&L)`.
4. **A protected core** — sells stop at `min_core_pct`.
5. **A circuit breaker** — a coin below `-breaker_pct` for `breaker_days` stops being
   dip-bought, and says so once. It is never sold at a loss.

Plus a knife floor: past a `buy_floor_pct` daily drop, no buys.

## Beyond the ladder

**`--steer`** applies the regime read above. In a confirmed bull the sell policy sells a
tranche the first time price reaches each multiple of cost, and trails the running peak
once it arms, re-arming from each hit. `--armed BTC` forces a one-shot exit when you have
a signal the tool does not. The core is never sold, and nothing is ever sold below
`cost + first_pct`.

**`rungbot kpi`** reports the Mayer multiple, Pi-cycle ratio, daily and weekly RSI,
drawdown, distance from the 200-day and a cycle phase. Values the history cannot support
read `-`; the phase reads `unknown`. Context only — the ladder does not read them.

**`rungbot research`** screens the market for coins deeply off their high that still earn
fees, value first and dislocation second (CoinPaprika + DefiLlama, both keyless).
`--llm 'claude -p'` pipes each candidate's facts to any command on stdin; without it the
gate is arithmetic. Never wired to the ladder.

**`rungbot research <stage>`** is the weekly version of that screen, as a pipeline that
composes through one ledger file:

| Stage | Does |
|---|---|
| `oppscan` | the tradable band, ranked by distance from the all-time high (CoinPaprika) |
| `survivor build-index \| select \| run` | a DefiLlama fees/TVL index, a value-first pick, then web evidence and one LLM verdict per coin |
| `catalyst search \| synthesize` | web evidence of a forward catalyst, then one LLM verdict per coin |
| `unlocks build-index \| enrich` | the next 180 days of token-unlock cliffs (DefiLlama's open CDN) |
| `report [--refresh] [--commit]` | reads the regime, runs the matching thesis, writes one dated note and a short email |
| `theses [--example]` | which screen runs in which regime; the wording lives in a YAML file you edit |

No model provider is built in. `research.llm.command` names any command that reads a
prompt on stdin and answers on stdout; rungbot **always** appends a spend cap to it
(`--max-budget-usd 0.10` by default, flag and amount configurable, never off) and adds
nothing else, so it runs with exactly the permissions you wrote into the command. With no
command configured, the LLM stages refuse to run. The search key (`EXA_API_KEY`), the
Resend key and the note token are read from the environment, never from the config.
`report` without `--commit` is a dry run. See `rungbot research help` and
[`contrib/systemd`](contrib/systemd) for a weekly timer.

**`--notify`** posts to `notify.webhook_url`, or mails `notify.email` when no webhook is
set, deduplicated to one message per new signal and one reminder a day. The Resend key
comes from `RESEND_API_KEY`, never the config. Every run also records why each coin did
nothing; `--save` appends `decisions.jsonl` beside the state file.

rungbot has two alert channels, email and webhook. A config that still names a channel
removed in 0.9.0 keeps running, and one warning line names the key to delete (see the
[changelog](CHANGELOG.md)). What each channel carries:

| Alert | Email set | Webhook only |
|---|---|---|
| `rungbot-exec run`: signals, fills, sell-policy switches, bull-policy sells, the BTC level, errors | email | webhook |
| wallet unbond alert | email | webhook |
| `watch regime`, `zone`, `froth`, and the notice that `daily` or `divergence` failed | email | webhook |
| `watch btc`, `watch divergence` | email | not sent: these need email |
| `plan --notify` | webhook when set, else email | webhook |

`rungbot` reads the webhook from `notify.webhook_url`, `rungbot-exec` from
`notify.webhook.url`. Alerts reach it as JSON with `source`, `subject` and `text`;
`plan --notify` posts its report. `notify.email.endpoint` replaces the Resend address in
both, for a relay or a local test; the Resend key is sent there, so name only a host you
trust.

## Watchers

`rungbot watch <regime|btc|zone|froth|divergence|daily>` runs the read-only checks that
mail you when the market or the book needs a human. None of them places, cancels or
halts anything; each mail says what to run by hand. `--dry-run` prints instead of
sending. State files sit side by side and are written by rename, so a crash never
leaves half a file.

| Watcher | Mails when |
|---|---|
| `regime` | the bull/chop/bear label flips, and again when it confirms (14 days held). A confirmed label that later returns is announced again. |
| `btc` | BTC enters the heads-up band or breaks your alert line. Once per crossing; re-arms 2% back above. |
| `zone` | a resting buy has sat far below spot too long, a coin starts or stops running, or cash sits idle. |
| `froth` | the heat level changes: fear & greed, funding, open interest, BTC's Mayer multiple. |
| `divergence` | live results fall behind the last backtest, or the drawdown passes its worst window. Once per guard per baseline. |

`daily` runs `froth` then `zone`. Email goes through Resend (`RESEND_API_KEY`). With no
email configured, the `regime`, `zone` and `froth` alerts and the notice that a `daily` or
`divergence` check failed go to `notify.webhook_url`; the `btc` and `divergence` mails
need email. The watchers read the executor's order journal and a
balances snapshot from the paths under `watch:`, so `rungbot` still holds no venue key.
`watch.regime.hist_days`, `watch.regime.confirm_days` and `watch.zone.alt_run_tripwire`
are whole numbers, in the file and in their environment overrides (`REGIME_HIST_DAYS`,
`REGIME_CONFIRM_DAYS`, `ZONE_ALT_RUN_TRIPWIRE`). A numeric override that is `NaN` or
infinite is refused, and a blank one counts as unset.
Example systemd units are in [`contrib/systemd`](contrib/systemd).

**`rungbot backtest`** replays the configured ladder over past prices; it never trades.
`window --book FILE` replays the supplied price samples (28 days by default) from a start book of
holdings and free stable, skipping any trade below the pair's minimum order, and writes
the book it started from. `--fee-pct PCT` charges a trading fee on every simulated buy
and sell and prints the total (default: fee-free); fills are at the period's price, with
no slippage. Cadence comes from the history's median timestamp spacing; daily samples
remain daily, and the 24-hour lookback uses that spacing. `--days` selects the fetched
window and labels the report; it does not resample or trim an explicit `--history` file.
Each history point is `[epoch_seconds, price]`, not an OHLC candle. A dip or rally
between samples is invisible to this replay: it does not reconstruct a high/low path
or infer fills between points. Use the same sampling cadence when comparing runs;
results describe the supplied samples, not every price the market visited.

A price history whose coin has fewer than two points, whose timestamps
repeat or run backwards, or that holds a zero, negative or NaN price, is refused with
the coin named. Window and monthly inputs
must also contain every configured coin: an omitted coin produces a named input error
instead of a replay panic. Sweep still reports and excludes coins without history.
On stderr, `window` also notes
a gap in a coin's history (spacing over three times its usual step) and a coin whose
history ends early, as a delisted coin's does, and a run where one price repeats for
four points or more across a day or longer, as a feed that carries the last price forward
over a halt writes it, and a point less than half the usual step after the one before,
as a second bar for one period is (a series' last point, the live price at fetch time,
is left out); stdout and the exit code are unchanged.
`sweep` replays the same window under nine band and core variants. `monthly` runs
several windows (`backtest.windows`, default 28/90/180), flags REVIEW when a variant
beats the live bands by more than `backtest.drift_band_pct`, probes per-coin bands, and
writes an expectation file a later run is measured against; `--dry-run` prints it,
`--notify` sends it. Price history comes from CoinGecko: give each coin a
`coingecko: <id>`. `backtest.percoin: off` skips the per-coin probe; any value that is
not clearly on or off is refused. For a monthly verdict, schedule it and keep the log:

```
0 7 1 * *  rungbot backtest monthly --book ~/book.json --notify >> ~/backtest.log 2>&1
```

`backtest replay <study>` runs the research studies behind the sell policy over cached
daily candles: BTC confirmations and the dip rungs after them, whether they transfer to
alts, the anatomy of cycle tops, and the sell policy replayed across them.
`replay example` prints a study file to start from; `replay fetch` caches its candles.

## Execution

```bash
cargo install rungbot-exec

rungbot plan --json > plan.json
rungbot-exec plan --from plan.json --budget 1000 --pair-map BTC=BTC_USDT
rungbot-exec sync --from plan.json --budget 1000 --pair-map BTC=BTC_USDT \
    --live --i-understand
rungbot-exec reconcile      # books fills, part-fills and venue cancels
```

The ladder decides with no key loaded; the rails refuse; the journal writes a
deterministic id **before** the venue is called; only then is a request signed.
`sync` places from a fresh plan only: one generated more than `--max-plan-age` minutes
ago (default 60) is refused, and the slippage rail compares the plan's price with the
venue's price at the moment of placing.
`sync` places **GTC limit orders only** — a resting order fills while the machine is
asleep. `reconcile` reads each open order back and books what happened: a fill net of
a base-coin fee, the filled part of an order that left the book, and a resize made in
the venue's own app, which it re-attaches to instead of writing the rung off. One
writer at a time holds the journal (`run`, `sync`, `reconcile`, `cancel`, `archive`,
`import-cex --write`; a second waits up to `RUNGBOT_LOCK_WAIT` seconds, default 120),
and a journal that exists but does not parse stops the run instead of reading as empty.
Every subcommand finds the journal as `run` does (`--journal`, else the run config's)
and takes the same lock on it (`run_lock`, else `RUNGBOT_LOCK`, else `<journal>.lock`).
`cancel --pair PAIR` lists a pair's resting orders and, with `--live --i-understand`,
cancels them, journaled or not; `--order-id ID` narrows it to that one venue order (an
order left behind outside the journal, say), and an id that is not resting cancels nothing
and exits 1.

The journal is a plain JSON object keyed by client id; finished cancels older than 30
days move to `orders-archive.jsonl` with `rungbot-exec archive`. `rungbot-exec
import-cex DIR` reads an existing `orders-journal.json` in the same format, prints what
it found and checks every row reads back as written; `--write` imports it, together
with the ladder state, P&L ledger, stale-order flags, decision log, signal-notice
dedupe and level-alert state it finds beside it. `import-cex DIR --config` prints the
run config that bot runs with as YAML (its values are yours: keep the output private),
halt file and sell-arm file included, so the file you touch to stop the old bot stops
this one.

`rungbot-exec run` is one complete scheduled run from a single YAML file
([`contrib/rungbot-run.example.yaml`](contrib/rungbot-run.example.yaml) lists every
knob): regime label and RUN gate, dip-buy and sell signals, market orders behind every
rail when `trade_mode: live` and `live_trading_enabled: yes`, the bull sell policy,
housekeeping, the decision log `decisions.jsonl`, one mail per new signal and the BTC
level alert. `--dry-run` computes and prints without placing, saving or mailing
anything; a run that finds another holding the lock prints `SKIPPED` and exits 0.
[`contrib/systemd`](contrib/systemd) runs it every 30 minutes. Every fill goes into
the housekeeping mail, or into the signal mail when the same run has a new signal. A fill
line ends with the order's venue, price and note: `[gate @ $0.1 | zone 1]`. With no
email set, these mails go to `notify.webhook.url`.

`rungbot-exec health` answers "is the scheduled run still running?" without calling a
venue: the last completed run from the decision log, whether the journal reads, the
trade mode, the halt file and the balances snapshot's age. It exits 1 when the last
run is older than `--max-age` minutes (default 90) or the journal does not read, and
takes `--json`. It warns about open orders whose last poll failed, about open orders
that share a venue, pair, side and price, about orders marked filled with no filled
amount, about cash the venue freed by a cancel that no run has re-laddered within
2 hours, and about open orders that have had no venue order id for over 15 minutes, which
reconcile cannot poll; `--max-rest-days D` also warns about open orders resting longer than D days.
`--strict` exits 1 on a warning too.

`rungbot-exec env` shows the run config it reads, its state directory and each
environment variable that overrides one of its knobs, with the value applied (`--json`).

`rungbot-exec status` shows the journal (open orders, the last 24 hours, failing polls,
venue cancels, orders that already filled in part) and takes `--json`.
`rungbot-exec fills` prints every fill the journal booked, oldest first, as CSV for a
P&L sheet or a tax tool (`--json`, `--since YYYY-MM-DD`).

`rungbot-exec pairs` asks each routed venue whether the pair still trades: Gate's trade
status and any delisting date it announced, Binance's symbol status, and whether Revolut
X still lists the pair. It exits 1 when a pair is gone, halted or has a delisting date,
so a daily timer hears of a delisting before the ladder's orders start failing. It also
compares the host clock with Binance's and Gate's unsigned server time: a signed request
carries the host's timestamp, and Binance refuses one more than 1 s ahead or 5 s behind
(its `recvWindow`), Gate one more than 60 s off. Past half that window it warns; outside
it, every signed call would fail, so it exits 1 (`clock` in `--json`, with `offset_s`).
For an alarm that also fires when the host itself is down, set
`heartbeat_url` in the run config (or `RUNGBOT_HEARTBEAT_URL`): every completed run
then GETs it, so a dead-man's switch such as healthchecks.io or Uptime Kuma alerts
when the pings stop. Dry and shadow runs do not ping.

`rungbot-exec snapshot` is the read-only dashboard collector, on the same file's
`dashboard:` block. It writes `data.json` (balances, P&L, the order log, the onramp
top-up card, the regime read, decisions, churn), `scenarios.json` (today's book
replayed along past cycles under hold, the old ladder and the bull sell policy, the
book at fractions of each coin's all-time high, and a seeded Monte Carlo of the next
cycle top) and `wallets.json` (self-custody balances and staking from public chain
APIs, with an alert when it is time to start unbonding). With `DASHBOARD_DEPLOY=1` it
then runs `dashboard.deploy_command`; the third failed deploy in a row exits 1.

`rungbot-exec balances` is the read-only balance bridge for the keyless layers. It
writes `balances.json` into `state_dir`, every asset's free and locked amount per
routed venue, which the watchers read through `watch.balances`; with `--book FILE` it
also writes the start book `rungbot backtest monthly --book` replays (held per coin,
free stable per venue, coins per venue), only when every venue was read.

`rungbot-exec deposits` starts a run as soon as new cash lands. Neither venue pushes
balance changes, so it reads every routed venue's balances once (read-only) and
compares each free EUR, USD, USDC and USDT amount with the previous check, kept in
`deposits-state.json` in `state_dir`. An asset that rose by `deploy_min_usd` or more
prints an `INFLOW` line, and `--on-inflow CMD` then runs CMD, for example a start of
`rungbot-run.service`; `contrib/systemd/rungbot-deposits.timer` runs the check every
minute. Only money from outside the bot counts: after a run moved cash (the journal
or the decision log changed) or a sell filled (a coin's total fell on the venue),
the check records the new amounts instead. The first check of a venue only records
it, and a check that meets a run holding the run lock reads nothing.

Use `dashboard.wallet_unbond_not_before` to defer a wallet's unbonding prompt until a
UTC date, for example `PHA: "2029-10-05"`. While waiting, the dashboard shows the date
and a previously fired alert re-arms, even if public reads fail. On and after the
date, the existing price-band and confirmed-bull checks still apply; the date alone
does not trigger a notification. Wallets without a configured date keep their rules.

| Rail | Default | |
|---|---|---|
| mode | off | `--live` |
| acknowledgement | none | `--i-understand`, every run |
| halt file | `~/.config/rungbot/HALT` | present ⇒ nothing is placed |
| per order / per day | 50 / 200 across 10 | `--max-order` `--max-daily` `--max-orders` |
| slippage | 2% against the venue's price now | `--max-slippage` |
| per week | off | `--max-weekly` (7 rolling days) |
| per coin per day | off | `--max-coin-daily` (24 rolling hours, one coin) |
| bid-ask spread | off | `--max-spread P` (sync refuses above P% of the mid, or with no book) |
| plan age | 60 min | `--max-plan-age` (`0` = off) |
| exact plan | off | `--expect-plan D`: `plan` prints the digest D of its orders; `sync` places nothing else |

The client id derives from intent — symbol, side, rung, 30-minute window — so a crash
between the venue accepting an order and the state being saved cannot place it twice.

Venues: Gate (the default), Revolut X and Binance, chosen with `--venue`. Keys come from
the environment (`RUNGBOT_GATE_KEY` / `RUNGBOT_GATE_SECRET`, `RUNGBOT_BINANCE_KEY` /
`RUNGBOT_BINANCE_SECRET`, `RUNGBOT_REVX_KEY` / `RUNGBOT_REVX_PRIVATE_KEY_PEM`) or a
mode-600 `~/.config/rungbot/<venue>.env`, never the watchlist; a key file (or Revolut X
private key) others can read is refused. **Gate disables a key with no IP allowlist
after 90 days, silently.** `rungbot-exec keys check --venue V` verifies the key works
from your address, gives the key file's age (with a warning from day 80 on Gate and
Binance) and states what it cannot check — no venue here exposes its key's
permissions, so confirm withdrawals are off in their UI yourself. `RUNGBOT_OFFLINE=1`
refuses every network call, signed or public. `RUNGBOT_READ_RETRY=1` sends a read (a
`GET`: balances, prices, pair rules, order status) once more a second later when it
fails on the way or the venue answers 429 or a 5xx; an order, cancel or other write is
never repeated.

## Layout

| Crate | |
|---|---|
| [`rungbot-core`](crates/rungbot-core) | The strategy as pure logic. No clock, files or network; compiles to `wasm32`. |
| [`rungbot`](crates/rungbot) | The `rungbot` binary. Holds no key. |
| [`rungbot-notify`](crates/rungbot-notify) | Email (Resend) and webhook, plus signal-notice dedupe. Shared by both binaries; holds no venue key. |
| [`rungbot-backtest`](crates/rungbot-backtest) | Backtests and replays as pure computation over price history. |
| [`rungbot-research`](crates/rungbot-research) | The weekly research pipeline: dislocation screen, fundamentals, unlocks, and an optional LLM verdict with a spend cap. Holds no venue key. |
| [`rungbot-exec`](crates/rungbot-exec) | The `rungbot-exec` binary. Holds the key. Opt-in. |

## Testing

`cargo test --workspace` runs fully offline: `RUNGBOT_OFFLINE=1` makes every network layer
refuse, so a test that forgets to inject data fails instead of hitting an exchange. CI
covers Linux, macOS and Windows, clippy, rustfmt, the `wasm32` build, packaging and an
end-to-end smoke test.

[The golden test](crates/rungbot-core/tests/golden.rs) replays a frozen ten-step scenario
generated by the reference implementation this crate replaced, so a refactor that changes
sizing or a boundary fails even when every unit test passes. The backtests and replays
have [their own goldens](crates/rungbot-backtest/tests), recorded from the reference's
backtest and study scripts on public candles and compared byte for byte.

## Risk

Not financial advice, and no warranty. **Ladders lose money in a sustained downtrend: you
buy every rung on the way down.** Rule 5 exists because that happens.

rungbot is not a backtester and not a portfolio tracker. It does not know your balances,
which is why sizes are percentages. It *is* an executor, but only once you install
`rungbot-exec` and arm it — the ladder on its own places nothing.

MIT. See [LICENSE](LICENSE).

## Configuration parsing

- Indented children below a scalar value are rejected with a line number instead of being read as sibling settings.
- Sibling keys in a YAML mapping must use the same indentation; different mappings may still use different widths.
- YAML indentation uses spaces; a tab in indentation is reported with its line number.
- Quoted YAML values require a closing quote and cannot have extra text after it; errors name the input line.
- A hash starts a YAML comment only after whitespace; URL fragments and apostrophes in plain values keep their text.
- Double-quoted YAML values decode standard escapes and Unicode; use doubled backslashes in a double-quoted Windows path, or single quotes for a literal path.
- Single-quoted YAML uses two apostrophes for one literal apostrophe and preserves backslashes exactly.
- The notify.email section must be a mapping.
- Comma-separated numeric lists reject leading, trailing or repeated commas and blank entries; null still selects the default.
