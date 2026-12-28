# Changelog

## 0.9.2

Fill alerts say more, and they reach you without email. Trading behaviour is the same as in 0.9.1.

- Every buy and sell fill in the mails of `rungbot-exec run` ends with the venue, the price and the order's note, for example `[gate @ $0.1 | zone 1]`. A ladder order has no note, so its rung is named; a bull-policy sell names the rule that sold.
- With a webhook and no email, the mails of `rungbot-exec run` now go to the webhook: signals, fills, sell-policy switches, bull-policy sells, the BTC level alert and errors. Before, they reached nobody. With email set nothing changes.
- `rungbot` now honours `notify.email.endpoint`, as `rungbot-exec` already did.
- The warning about old Telegram keys says which alerts still need email: `watch btc` and `watch divergence`. The README has a table of which alert uses which channel.

## 0.9.1

The first published release after 0.8.6. It brings everything listed under 0.9.0 and 0.8.7, which had no release of their own. Trading behaviour is the same as in 0.8.6.

**Breaking:** Telegram is gone. Alerts go out by email (Resend) or to a webhook.

- An old config keeps running: Telegram keys are ignored and one warning line names the ones to delete. If Telegram was your only channel, set `notify.email` or a webhook; the steps are under 0.9.0.
- The wallet unbond alert and the notice that `watch daily` or `watch divergence` failed now arrive by email, or at the webhook when no email is set.
- Config mistakes are named instead of guessed: blank entries in number lists, tabs or uneven indentation, unclosed quotes, text after a closing quote, children below a plain value, and `notify` sections of the wrong kind stop with a message.
- YAML values are read the way YAML defines them: escapes and Unicode in double quotes, backslashes and doubled apostrophes in single quotes, and `#` inside a URL. A Windows path in double quotes needs doubled backslashes; single quotes keep it as written.
- The code passes the lints of Rust 1.101, and the tests pass on Windows paths.

## 0.9.0

**Breaking:** Telegram is gone. Alerts go out by email (Resend) or to a webhook.

What to do:

- Delete the `telegram` block and `telegram_chat_id` under `notify`, and `telegram_fill_venues` from the run config. Until you do, runs keep working: the keys are ignored and one warning line names them.
- If Telegram was your only channel, set `notify.email`, or a webhook (`notify.webhook_url` for `rungbot`, `notify.webhook.url` for `rungbot-exec`). The warning says so when no channel is left. The mails of `rungbot-exec run`, `watch btc` and `watch divergence` need email.
- Remove `RUNGBOT_TELEGRAM_TOKEN` from your environment; nothing reads it.

What changed:

- Fills, sell-policy switches and bull-policy sells are in the run's mail, as before; the extra Telegram ping is gone.
- The wallet unbond alert and the notice that `watch daily` or `watch divergence` failed used to go to Telegram only. They now go by email, or to the webhook when no email is set.
- `plan --notify` mails the result when no webhook is set. The `regime`, `zone` and `froth` alerts go to the webhook when no email is set.
- The watchers' log line reads `sent: email=True | <subject>`, or `sent: webhook=True | <subject>`.
- `rungbot-notify`: the `telegram` module and `TelegramConfig` are removed, and `Delivery` names the channel used and whether it took the alert.

## 0.8.7

- Comma-separated numeric lists reject leading, trailing or repeated commas and blank entries; null still selects the default.
- The notify.email and notify.telegram sections must be mappings; Telegram host_prefix and disable_notification must be unquoted YAML booleans such as true or false.
- Single-quoted YAML uses two apostrophes for one literal apostrophe and preserves backslashes exactly.
- Double-quoted YAML values decode standard escapes and Unicode; use doubled backslashes in a double-quoted Windows path, or single quotes for a literal path.
- A hash starts a YAML comment only after whitespace; URL fragments and apostrophes in plain values keep their text.
- Quoted YAML values require a closing quote and cannot have extra text after it; errors name the input line.
- YAML indentation uses spaces; a tab in indentation is reported with its line number.
- Sibling keys in a YAML mapping must use the same indentation; different mappings may still use different widths.
- Indented children below a scalar value are rejected with a line number instead of being read as sibling settings.

## 0.8.6

Mistyped input now stops with a message that names it, instead of running with a value you did not mean.

- `rungbot research`: a switch written with a value, such as `--json=false` or `--commit=no`, is refused. Before, it switched the option on.
- `rungbot research`: an option whose value is missing or blank is refused, so it can no longer take the next option as its value.
- `rungbot research`: an option given twice is refused, so you always know which value was used.
- `rungbot research oppscan`, `theses` and `report` refuse extra words they do not use.
- Watcher settings that count something (`hist_days`, `confirm_days`, `alt_run_tripwire`) must be whole numbers in the watchlist file. Before, a fraction was cut off silently.
- Watcher environment variables refuse `NaN` and infinite values.
- Watcher environment variables that count something (`REGIME_HIST_DAYS`, `REGIME_CONFIRM_DAYS`, `ZONE_ALT_RUN_TRIPWIRE`) must be whole numbers too.
- Number lists such as `backtest.windows` must be written as `28, 90, 180`. Before, a list in brackets or a nested section was ignored and the defaults ran.
- `backtest.percoin` accepts only on/off, true/false, yes/no, y/n or 1/0. Before, a typo switched it on.
- The backtest replays, the fill odds and the dashboard scenarios check every cached history file before using it. A damaged file is refused with its name and the first fault found.

## 0.8.5

- Refuse nonfinite fractional and oversized model timeouts.
- Apply finite and integer validation to environment overrides.
- Refuse fractional and out-of-range research counts.
- Validate nested research sections before constructing clients.
- Refuse scalar nested watcher sections instead of silently using defaults.
- Validate the research configuration path before stage dispatch.
- Refuse ambiguous duplicate CLI option assignments.
- Refuse missing and blank CLI option values.
- Refuse values attached to presence-only CLI switches so a false-looking value cannot activate them.

## 0.8.4

- Fail health checks when the latest completion timestamp is in the future. Related health report: https://github.com/Niqnil/rustrade/issues/773.

- Refuse duplicate YAML keys with their input line instead of overwriting the first value. Related configuration report: https://github.com/freqtrade/freqtrade/issues/13785.

- Refuse invalid backtest windows and numeric options before replay or derived file writes. Related validation report: https://github.com/jesse-ai/jesse/issues/641.

- Refuse scalar configuration sections instead of silently using defaults. Related input-shape report: https://github.com/ccxt/ccxt/issues/31356.

- Validate starting input maps and numeric domains while preserving exact integer counts. Related input validation report: https://github.com/freqtrade/freqtrade/issues/13785.

- Preserve exact integer timestamps, reject fractional timestamps, and handle wide timestamp spans in history diagnostics. Related timestamp report: https://github.com/QuantConnect/Lean/issues/10235.

- Check saved input against the same schema used by its reader. Related persistence report: https://github.com/jesse-ai/jesse/issues/643.

- Reject nonfinite strategy configuration values before use. Related configuration report: https://github.com/freqtrade/freqtrade/issues/13739.

- Reject malformed replay candle caches with a named input error, and report unavailable comparisons without panicking when valid history has no completed confirmations. Related input-shape report: https://github.com/ccxt/ccxt/issues/31356.

## 0.8.3

- Restore current stable Clippy compatibility in exact arithmetic and trailing-stop replay without changing replay calculations.
- `rungbot-exec pairs` compares the host clock with Binance's and Gate's server time, warns past half of the venue's signed-request window and exits 1 outside it, before a drifting clock fails every signed order with a timestamp error.
- Clarify sampled-price window cadence and between-sample limits, with public-interface regression coverage for sampled dips, hourly/daily histories and inclusive trailing-stop dates.
- `rungbot-exec health` warns about open orders that have had no venue order id for over 15 minutes: reconcile polls by venue id, so such an order is never read back and would otherwise look alive.
- `rungbot-exec cancel --order-id ID` cancels one resting venue order instead of every order on the pair, for example an order left outside the journal; an id that is not resting cancels nothing and exits 1.
- `rungbot backtest window` notes on stderr a run where one price repeats for four points or more across a day or longer, as a feed that carries the last price forward over a halt writes it; the replay and its report are unchanged.
- Binance, Gate and Revolut X keep an amount or price that already sits on the venue's step or precision (`0.3` with a `0.1` step, `1.15` at two decimals) instead of rounding it one step lower through a floating point artefact; values between steps still round down.
- `rungbot backtest window` notes on stderr a point less than half its series' usual spacing after the one before, as a second bar for one period is; the replay and its report are unchanged.
- Backtest histories with a zero, negative or NaN price are refused with the coin and timestamp named, instead of replaying that point as if the market had not moved.

## 0.8.2

- Report a named input error instead of panicking when a window or monthly backtest history omits a configured coin, for both explicit history files and cached data.
- Preserve sweep exclusion of coins without history and valid replay results, with offline CLI regression coverage.

## 0.8.1

- Treat whitespace-only XDG cache and state directories as unset for backtests, consistently with the other CLI paths. Preserve explicit path overrides and nonempty paths containing spaces.
- Add CLI regression coverage for cache lookup and monthly expectation output under isolated HOME/XDG settings.
