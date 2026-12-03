//! The input contract of a daily candle cache, checked before any reader indexes a row
//! or calculates with it.
//!
//! A cache is a non-empty list of rows, one per UTC day, dates strictly rising (no
//! duplicate day). A row is a list whose first item is a valid `YYYY-MM-DD` date and
//! whose next items are prices: finite, positive numbers. An `ohlc` row carries
//! `[date, open, high, low, close, ...]` with low and high containing open and close; a
//! price row carries `[date, price, ...]`.
//!
//! Each reader keeps its own JSON type and its own number conversion, and hands rows
//! over as [`Row`]s; [`check`] answers with the first fault and the row it sits in.

use std::fmt;

use crate::watch::json::Json;

/// What a cache's rows hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// `[date, open, high, low, close, ...]`.
    Ohlc,
    /// `[date, price, ...]`.
    Price,
    /// `[date, open, high, low, close, ...]`, or a `[date, price]` row.
    OhlcOrPrice,
}

/// One cache row as its reader sees it. `None` for a row that is not a list.
#[derive(Debug, Clone, PartialEq)]
pub struct Row<'a> {
    /// The first item, when it is a string; `None` for a missing or non-string date.
    pub date: Option<&'a str>,
    /// Every item after the date, read as a number by the reader's own conversion;
    /// `None` for an item that is not a number.
    pub values: Vec<Option<f64>>,
}

/// The first thing wrong with a cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    /// 1-based row number, `None` for a fault of the whole file.
    pub row: Option<usize>,
    pub message: &'static str,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.row {
            Some(n) => write!(f, "row {n}: {}", self.message),
            None => f.write_str(self.message),
        }
    }
}

/// True for a valid calendar date written as `YYYY-MM-DD`.
pub fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
        && crate::scenarios::parse_day(s).is_some()
}

/// The first fault of a cache. `rows` is `None` when the file is not a list.
pub fn check(rows: Option<&[Option<Row<'_>>]>, shape: Shape) -> Result<(), Fault> {
    let whole = |message| Fault { row: None, message };
    let rows = rows.ok_or_else(|| whole("expected a list of candle rows"))?;
    if rows.is_empty() {
        return Err(whole("no candle rows"));
    }
    let mut previous: Option<&str> = None;
    for (index, row) in rows.iter().enumerate() {
        let fail = |message| Fault {
            row: Some(index + 1),
            message,
        };
        let row = row
            .as_ref()
            .ok_or_else(|| fail("a candle row must be a list"))?;
        let ohlc = match shape {
            Shape::Ohlc => true,
            Shape::Price => false,
            // a price row is exactly `[date, price]`; anything longer is a candle
            Shape::OhlcOrPrice => row.values.len() != 1,
        };
        let width = if ohlc { 4 } else { 1 };
        if row.values.len() < width {
            return Err(fail("incomplete candle row"));
        }
        let date = row.date.ok_or_else(|| fail("date must be YYYY-MM-DD"))?;
        if !is_day(date) {
            return Err(fail("date must be a valid YYYY-MM-DD"));
        }
        match previous {
            Some(last) if date == last => return Err(fail("duplicate date")),
            Some(last) if date < last => return Err(fail("dates must rise in time")),
            _ => {}
        }
        previous = Some(date);
        let prices = row.values[..width]
            .iter()
            .copied()
            .collect::<Option<Vec<f64>>>()
            .ok_or_else(|| fail("prices must be numbers"))?;
        if prices.iter().any(|p| !p.is_finite() || *p <= 0.0) {
            return Err(fail("prices must be finite and positive"));
        }
        if ohlc {
            let (open, high, low, close) = (prices[0], prices[1], prices[2], prices[3]);
            if low > open || low > close || high < open || high < close || low > high {
                return Err(fail("OHLC extremes do not contain open and close"));
            }
        }
    }
    Ok(())
}

/// A cache parsed as [`Json`], as rows for [`check`]: numbers and numeric strings are
/// prices, as `float()` reads them; `None` when the cache is not a list.
pub fn json_rows(doc: &Json) -> Option<Vec<Option<Row<'_>>>> {
    let Json::Arr(rows) = doc else {
        return None;
    };
    Some(
        rows.iter()
            .map(|r| match r {
                Json::Arr(items) => Some(Row {
                    date: items.first().and_then(Json::as_str),
                    values: items
                        .iter()
                        .skip(1)
                        .map(|v| match v {
                            Json::Bool(_) => None,
                            other => other.to_float(),
                        })
                        .collect(),
                }),
                _ => None,
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(date: &str, values: &[f64]) -> Option<Row<'static>> {
        Some(Row {
            date: Some(Box::leak(date.to_string().into_boxed_str())),
            values: values.iter().map(|v| Some(*v)).collect(),
        })
    }

    fn fault(rows: &[Option<Row<'_>>], shape: Shape) -> String {
        check(Some(rows), shape).unwrap_err().to_string()
    }

    #[test]
    fn a_valid_cache_passes() {
        let rows = [
            row("2020-01-01", &[10.0, 12.0, 9.0, 11.0]),
            row("2020-01-02", &[11.0, 11.0, 11.0, 11.0, 5.0]),
        ];
        assert_eq!(check(Some(&rows), Shape::Ohlc), Ok(()));
        let prices = [row("2020-01-01", &[10.0]), row("2020-01-03", &[9.0])];
        assert_eq!(check(Some(&prices), Shape::Price), Ok(()));
        let mixed = [
            row("2020-01-01", &[10.0]),
            row("2020-01-02", &[10.0, 12.0, 9.0, 11.0]),
        ];
        assert_eq!(check(Some(&mixed), Shape::OhlcOrPrice), Ok(()));
    }

    #[test]
    fn each_malformed_kind_names_its_first_fault() {
        let ok = row("2020-01-01", &[10.0, 12.0, 9.0, 11.0]);
        assert_eq!(
            check(None, Shape::Ohlc).unwrap_err().to_string(),
            "expected a list of candle rows"
        );
        assert_eq!(fault(&[], Shape::Ohlc), "no candle rows");
        assert_eq!(
            fault(&[ok.clone(), None], Shape::Ohlc),
            "row 2: a candle row must be a list"
        );
        assert_eq!(
            fault(&[row("2020-01-01", &[10.0])], Shape::Ohlc),
            "row 1: incomplete candle row"
        );
        for short in [&[10.0, 12.0][..], &[10.0, 12.0, 9.0][..]] {
            assert_eq!(
                fault(&[row("2020-01-01", short)], Shape::OhlcOrPrice),
                "row 1: incomplete candle row"
            );
        }
        let mut no_date = ok.clone().unwrap();
        no_date.date = None;
        assert_eq!(
            fault(&[Some(no_date)], Shape::Ohlc),
            "row 1: date must be YYYY-MM-DD"
        );
        for bad in ["2020-02-30", "2020-1-01", "+202-01-01", "20200101xx"] {
            assert_eq!(
                fault(&[row(bad, &[10.0, 12.0, 9.0, 11.0])], Shape::Ohlc),
                "row 1: date must be a valid YYYY-MM-DD",
                "{bad}"
            );
        }
        assert_eq!(
            fault(&[ok.clone(), ok.clone()], Shape::Ohlc),
            "row 2: duplicate date"
        );
        assert_eq!(
            fault(
                &[ok.clone(), row("2019-12-31", &[10.0, 12.0, 9.0, 11.0])],
                Shape::Ohlc
            ),
            "row 2: dates must rise in time"
        );
        let mut text = ok.clone().unwrap();
        text.values[2] = None;
        assert_eq!(
            fault(&[Some(text)], Shape::Ohlc),
            "row 1: prices must be numbers"
        );
        for v in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
            assert_eq!(
                fault(&[row("2020-01-01", &[v])], Shape::Price),
                "row 1: prices must be finite and positive"
            );
        }
        assert_eq!(
            fault(&[row("2020-01-01", &[10.0, 9.0, 12.0, 11.0])], Shape::Ohlc),
            "row 1: OHLC extremes do not contain open and close"
        );
    }
}
