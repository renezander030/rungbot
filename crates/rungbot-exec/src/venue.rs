//! The surface every venue client offers, and the order shape they all parse into.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::http::VenueError;

/// One order as a venue reports it, normalised across venues.
///
/// * `base_qty` is `None` only for a Gate market buy with no average price yet: its
///   amounts are in the quote asset and the base cannot be derived.
/// * `quote` is the quote actually filled; `avg_price` the per-unit fill price.
/// * `fee` / `fee_asset` as reported. A buy fee charged in the base coin reduces what is
///   held (see [`crate::reconcile`]).
/// * `qty` is the order's base size (0 for a Gate market buy, whose size is quote).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParsedOrder {
    #[serde(default)]
    pub order_id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub filled: bool,
    #[serde(default)]
    pub base_qty: Option<f64>,
    #[serde(default)]
    pub quote: f64,
    #[serde(default)]
    pub avg_price: Option<f64>,
    #[serde(default)]
    pub price: Option<f64>,
    #[serde(default)]
    pub fee: f64,
    #[serde(default)]
    pub fee_asset: Option<String>,
    #[serde(default)]
    pub side: String,
    #[serde(default)]
    pub qty: f64,
    #[serde(default)]
    pub client_id: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Balance {
    pub free: f64,
    pub locked: f64,
}

/// Minimums and steps for one pair, in the venue-neutral shape callers size orders with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    pub min_base: f64,
    pub min_quote: f64,
}

/// What reconcile, placement and the status views need from any venue.
///
/// Order methods return the venue's raw response, exactly as the venue sent it; pass it
/// to [`Venue::parse_order`]. Amounts are rounded down to the pair's precision inside
/// the client before they are sent.
pub trait Venue {
    /// `gate`, `revx` or `binance`: the journal's `exch` value.
    fn name(&self) -> &'static str;
    fn parse_order(&self, raw: &serde_json::Value) -> Result<ParsedOrder, VenueError>;
    fn order_status(&self, pair: &str, order_id: &str) -> Result<ParsedOrder, VenueError>;
    fn open_orders(&self, pair: &str) -> Result<Vec<ParsedOrder>, VenueError>;
    fn cancel(&self, pair: &str, order_id: &str) -> Result<ParsedOrder, VenueError>;
    fn balances(&self) -> Result<BTreeMap<String, f64>, VenueError>;
    fn balances_full(&self) -> Result<BTreeMap<String, Balance>, VenueError>;
    fn price(&self, pair: &str) -> Result<f64, VenueError>;
    fn limits(&self, pair: &str) -> Result<Limits, VenueError>;
    fn round_amount(&self, pair: &str, amount: f64) -> Result<f64, VenueError>;
    fn round_price(&self, pair: &str, price: f64) -> Result<f64, VenueError>;
    /// Spend `quote` of the quote asset at market.
    fn market_buy(
        &self,
        pair: &str,
        quote: f64,
        client_id: Option<&str>,
    ) -> Result<serde_json::Value, VenueError>;
    fn market_sell(
        &self,
        pair: &str,
        base: f64,
        client_id: Option<&str>,
    ) -> Result<serde_json::Value, VenueError>;
    fn limit_buy(
        &self,
        pair: &str,
        base: f64,
        price: f64,
        client_id: Option<&str>,
    ) -> Result<serde_json::Value, VenueError>;
    fn limit_sell(
        &self,
        pair: &str,
        base: f64,
        price: f64,
        client_id: Option<&str>,
    ) -> Result<serde_json::Value, VenueError>;
    /// The smallest quantity increment the venue accepts for `pair`.
    fn qty_step(&self, _pair: &str) -> Result<f64, VenueError> {
        Ok(1e-8)
    }
    /// Stable credited on-chain since `since`, from the venue's own deposit history, or
    /// `None` when this venue cannot say (no deposit history on this client).
    fn deposits(&self, _since: f64) -> Option<Result<Vec<crate::gate::Deposit>, VenueError>> {
        None
    }
    /// The best bid and ask for `pair` right now, `None` when the venue gives no book here.
    fn book_top(&self, _pair: &str) -> Result<Option<(f64, f64)>, VenueError> {
        Ok(None)
    }

    /// Whether the venue still lists and trades `pair`, and any delisting it announced.
    /// A venue that does not report it says so with `tradable: None`.
    fn pair_status(&self, _pair: &str) -> Result<crate::pairs::PairStatus, VenueError> {
        Ok(crate::pairs::PairStatus {
            listed: true,
            tradable: None,
            state: "not reported by the venue".into(),
            delisting_ts: None,
        })
    }
    /// The venue's clock in epoch seconds, read from its unsigned time endpoint, or
    /// `None` when this client has no such endpoint.
    fn server_time(&self) -> Option<Result<f64, VenueError>> {
        None
    }
    /// Does `venue_cid`, as this venue echoes it, belong to journal id `cid`?
    fn id_matches(&self, venue_cid: &str, cid: &str) -> bool {
        venue_id_matches(self.name(), venue_cid, cid)
    }
}

/// `10 ** -p` for a precision in decimal places, with `0` read as 8 (a venue that
/// reports none).
pub fn step_from_precision(p: i64) -> f64 {
    let p = if p == 0 { 8 } else { p };
    10f64.powf(-(p as f64))
}

/// The bid-ask spread as a percent of the mid price; `None` for a book that is empty or
/// crossed (no bid, or an ask below the bid).
pub fn spread_pct(bid: f64, ask: f64) -> Option<f64> {
    (bid > 0.0 && ask >= bid).then_some((ask - bid) / ((ask + bid) / 2.0) * 100.0)
}

/// `floor(x / step) * step`, or `x` unchanged for a zero step. Round down, never up:
/// rounding an amount up can exceed the balance you have.
pub(crate) fn floor_to_step(x: f64, step: f64) -> f64 {
    if step > 0.0 {
        floor_steps(x / step) * step
    } else {
        x
    }
}

/// `n.floor()`, except that a count a rounding error below a whole number is that
/// number. Binary floating point puts an amount already on the step just below it
/// (`0.3 / 0.1` is 2.9999…), and a plain floor would drop a whole step or tick. The
/// tolerance is a billionth of a step, or a few units in the last place of a large
/// count, so a value between steps still rounds down. Shared by every venue's
/// rounding, so the rule has one owner.
pub(crate) fn floor_steps(n: f64) -> f64 {
    let whole = n.round();
    let tol = 1e-9_f64.max(n.abs() * 4.0 * f64::EPSILON);
    if whole > n && whole - n <= tol {
        whole
    } else {
        n.floor()
    }
}

/// Is `venue_cid` (what the venue echoes) the id we sent for journal id `cid`? Revolut X
/// is sent a uuid5 of it, Gate a hashed-down text, Binance and anything else the id.
pub fn venue_id_matches(exch: &str, venue_cid: &str, cid: &str) -> bool {
    if venue_cid.is_empty() || cid.is_empty() {
        return false;
    }
    match exch {
        "revx" => crate::ids::safe_revx_cid(cid).is_ok_and(|u| venue_cid.to_lowercase() == u),
        "gate" => crate::ids::gate_cid(cid).is_ok_and(|g| venue_cid == g),
        _ => venue_cid.starts_with(cid),
    }
}

/// Bad venue JSON as an error in the venue's voice.
pub(crate) fn shape_err(venue: &'static str, what: impl core::fmt::Display) -> VenueError {
    VenueError::new(venue, None, what.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spread_is_a_percent_of_the_mid_and_a_bad_book_has_none() {
        assert_eq!(spread_pct(99.0, 101.0), Some(2.0));
        assert_eq!(spread_pct(100.0, 100.0), Some(0.0));
        assert_eq!(spread_pct(0.0, 101.0), None);
        assert_eq!(spread_pct(101.0, 99.0), None);
    }

    #[test]
    fn floor_to_step_rounds_down_and_leaves_a_zero_step_alone() {
        assert_eq!(floor_to_step(1.7, 0.5), 1.5);
        assert_eq!(floor_to_step(0.99, 0.25), 0.75);
        assert_eq!(floor_to_step(2.0, 0.5), 2.0);
        assert_eq!(floor_to_step(1.234, 0.0), 1.234);
        assert_eq!(floor_to_step(1.234, -1.0), 1.234);
    }
}
