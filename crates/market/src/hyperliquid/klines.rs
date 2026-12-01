//! Hyperliquid candles. `candleSnapshot` answers an inclusive time window, oldest first, and only
//! the latest 5,000 candles of each native interval are available. The shared backward pager folds
//! unsupported lengths from native bars.

use super::Hyperliquid;
use super::wire::{MARKET_STATUSES, refusal};
use crate::error::ProviderError;
use crate::kline_endpoint::{self, KlineEndpoint};
use crate::paging::Paging;
use crate::venue::candles::{CandleRequest, CandleSource};
use degenview_market_core::market::bucket::{bucket_start_ms, next_bucket_start_ms};
use degenview_market_core::{DataSource, Kline, Timeframe};
use serde_json::{Value, json};
use std::time::Duration;

const HISTORY: usize = 5_000;
const PAGING: Paging = Paging {
    page: HISTORY,
    max_candles: HISTORY,
    pause: Duration::ZERO,
};

pub(crate) fn interval(timeframe: Timeframe) -> Option<&'static str> {
    if !DataSource::Hyperliquid.natives().contains(&timeframe) {
        return None;
    }
    Some(match timeframe {
        Timeframe::DAY_1 => "1d",
        _ if timeframe.unit() == degenview_market_core::TimeUnit::Minute => {
            match timeframe.count() {
                1 => "1m",
                3 => "3m",
                5 => "5m",
                15 => "15m",
                30 => "30m",
                _ => return None,
            }
        }
        _ => match timeframe.count() {
            1 => "1h",
            2 => "2h",
            4 => "4h",
            8 => "8h",
            12 => "12h",
            _ => return None,
        },
    })
}

/// Open of the oldest of `count` native candles ending at the candle containing `end_ms`.
/// Calendar buckets, rather than approximate durations, keep off-boundary minutes and long months
/// from losing the first requested candle.
fn window_start(base: Timeframe, end_ms: i64, count: usize) -> i64 {
    let mut start = bucket_start_ms(base, end_ms);
    for _ in 1..count.max(1) {
        start = bucket_start_ms(base, start - 1);
    }
    start
}

impl KlineEndpoint for Hyperliquid {
    const SOURCE: DataSource = DataSource::Hyperliquid;
    const PAGING: Paging = PAGING;

    fn page(
        &self,
        id: &str,
        base: Timeframe,
        limit: usize,
        before: Option<i64>,
    ) -> Result<Vec<Kline>, ProviderError> {
        let interval = interval(base)
            .ok_or_else(|| ProviderError::unsupported(DataSource::Hyperliquid, base))?;
        let end = before.map_or_else(|| self.clock.now_ms(), |before| before - 1);
        let start = window_start(base, end, limit).max(0);
        let body = json!({
            "type": "candleSnapshot",
            "req": {"coin": id, "interval": interval, "startTime": start, "endTime": end}
        })
        .to_string();
        let candles = parse_candles(&self.post_with(
            &body,
            MARKET_STATUSES,
            crate::ports::http::Retry::Transient,
        )?)?;
        // Hyperliquid includes candles opening at both endpoints. Keep at most the requested newest
        // rows even when the clock lands exactly on a candle boundary.
        let skip = candles.len().saturating_sub(limit);
        Ok(candles.into_iter().skip(skip).collect())
    }

    fn reach(&self, base: Timeframe, before_ms: i64) -> usize {
        let oldest = window_start(base, self.clock.now_ms(), HISTORY);
        if before_ms <= oldest {
            return 0;
        }
        let mut count = 0;
        let mut open = oldest;
        while open < before_ms && count < HISTORY {
            count += 1;
            open = next_bucket_start_ms(base, open);
        }
        count
    }
}

impl CandleSource for Hyperliquid {
    fn fetch_candles(&self, request: &CandleRequest<'_>) -> Result<Vec<Kline>, ProviderError> {
        kline_endpoint::candles(self, self.clock.now_ms(), request)
    }
}

fn parse_candles(body: &str) -> Result<Vec<Kline>, ProviderError> {
    if let Some(error) = refusal(body) {
        return Err(error);
    }
    let value: Value = serde_json::from_str(body)
        .map_err(|error| ProviderError::malformed(DataSource::Hyperliquid, error))?;
    value
        .as_array()
        .ok_or_else(|| ProviderError::malformed(DataSource::Hyperliquid, "expected candles"))?
        .iter()
        .map(parse_row)
        .collect()
}

pub(super) fn parse_row(row: &Value) -> Result<Kline, ProviderError> {
    let number = |key: &str| -> Result<f64, ProviderError> {
        row.get(key)
            .and_then(Value::as_str)
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| {
                ProviderError::malformed(
                    DataSource::Hyperliquid,
                    format!("invalid candle field {key}"),
                )
            })
    };
    let millis = |key: &str| -> Result<i64, ProviderError> {
        row.get(key).and_then(Value::as_i64).ok_or_else(|| {
            ProviderError::malformed(
                DataSource::Hyperliquid,
                format!("invalid candle field {key}"),
            )
        })
    };
    Ok(Kline {
        open_time: millis("t")?,
        close_time: millis("T")?,
        open: number("o")?,
        high: number("h")?,
        low: number("l")?,
        close: number("c")?,
        volume: number("v")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::candles::plan;
    use crate::error::ErrorKind;
    use crate::ports::fakes::Rig;
    use degenview_market_core::{InstrumentId, VenueSymbol};

    const MINUTE: i64 = 60_000;
    const NOON: i64 = Rig::NOON;

    fn symbol(text: &str) -> VenueSymbol {
        VenueSymbol::new(DataSource::Hyperliquid, text)
    }

    fn minute_rows(newest: i64, count: usize) -> String {
        let rows: Vec<Value> = (0..count as i64)
            .rev()
            .map(|back| {
                let open = newest - back * MINUTE;
                json!({"t":open,"T":open+MINUTE-1,"s":"HYPE","i":"1m","o":"10","h":"12","l":"9","c":"11","v":"1.5","n":2})
            })
            .collect();
        Value::Array(rows).to_string()
    }

    #[test]
    fn natives_have_the_exchange_interval_and_other_lengths_fold() {
        assert_eq!(interval(Timeframe::MINUTE_1), Some("1m"));
        assert_eq!(interval(Timeframe::HOUR_8), Some("8h"));
        assert_eq!(interval(Timeframe::DAY_1), Some("1d"));
        assert_eq!(interval(Timeframe::WEEK_1), None);
        assert_eq!(interval(Timeframe::MONTH_1), None);
        assert_eq!(interval(Timeframe::parse("3D").unwrap()), None);
        assert_eq!(
            plan(DataSource::Hyperliquid, Timeframe::WEEK_1)
                .unwrap()
                .base(),
            Timeframe::DAY_1
        );
        assert_eq!(
            plan(DataSource::Hyperliquid, Timeframe::MONTH_1)
                .unwrap()
                .base(),
            Timeframe::DAY_1
        );
        let folded = plan(DataSource::Hyperliquid, Timeframe::parse("22m").unwrap()).unwrap();
        assert_eq!(folded.base(), Timeframe::MINUTE_1);
        assert_eq!(folded.base_count(500), 501 * 22);
    }

    #[test]
    fn parses_real_candle_fields_and_preserves_the_provider_close() {
        let candles = parse_candles(r#"[{"T":1681924499999,"c":"29258.0","h":"29309.0","i":"15m","l":"29250.0","n":189,"o":"29295.0","s":"BTC","t":1681923600000,"v":"0.98639"}]"#).unwrap();
        assert_eq!(candles.len(), 1);
        assert_eq!(candles[0].open_time, 1_681_923_600_000);
        assert_eq!(candles[0].close_time, 1_681_924_499_999);
        assert_eq!(candles[0].open, 29_295.0);
        assert_eq!(candles[0].close, 29_258.0);
        assert_eq!(candles[0].volume, 0.98639);
        assert!(parse_candles(r#"[{"t":1}]"#).is_err());
        assert!(parse_candles(r#""Unknown coin""#).is_err());
    }

    #[test]
    fn the_newest_chart_is_a_bounded_post_with_the_canonical_coin() {
        let rig = Rig::new();
        rig.http
            .on("api.hyperliquid.xyz/info", &minute_rows(NOON, 2));
        let candles = Hyperliquid::new(&rig.context())
            .fetch_candles(&CandleRequest::latest(
                &symbol(" hype "),
                Timeframe::MINUTE_1,
                2,
            ))
            .expect("candles");
        assert_eq!(candles.len(), 2);
        let sent = rig.http.sent();
        let body: Value = serde_json::from_str(sent[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(body["type"], "candleSnapshot");
        assert_eq!(body["req"]["coin"], "HYPE");
        assert_eq!(body["req"]["interval"], "1m");
        assert_eq!(body["req"]["startTime"], NOON - MINUTE);
        assert_eq!(body["req"]["endTime"], NOON);
    }

    #[test]
    fn an_off_boundary_clock_still_includes_the_oldest_requested_candle() {
        let rig = Rig::new();
        rig.clock
            .advance(std::time::Duration::from_millis((MINUTE / 2) as u64));
        rig.http
            .on("api.hyperliquid.xyz/info", &minute_rows(NOON, 2));
        let candles = Hyperliquid::new(&rig.context())
            .fetch_candles(&CandleRequest::latest(
                &symbol("HYPE"),
                Timeframe::MINUTE_1,
                2,
            ))
            .expect("candles");
        assert_eq!(candles.len(), 2);
        let sent = rig.http.sent();
        let body: Value = serde_json::from_str(sent[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(body["req"]["startTime"], NOON - MINUTE);
        assert_eq!(body["req"]["endTime"], NOON + MINUTE / 2);
    }

    #[test]
    fn monthly_windows_and_reach_follow_calendar_buckets() {
        let end = 1_714_000_000_000;
        let current = bucket_start_ms(Timeframe::MONTH_1, end);
        let start = window_start(Timeframe::MONTH_1, end, 3);
        assert_eq!(
            next_bucket_start_ms(
                Timeframe::MONTH_1,
                next_bucket_start_ms(Timeframe::MONTH_1, start)
            ),
            current
        );
        let rig = Rig::new();
        let venue = Hyperliquid::new(&rig.context());
        let oldest = window_start(Timeframe::MONTH_1, NOON, HISTORY);
        assert_eq!(venue.reach(Timeframe::MONTH_1, oldest), 0);
        assert_eq!(
            venue.reach(
                Timeframe::MONTH_1,
                next_bucket_start_ms(Timeframe::MONTH_1, oldest)
            ),
            1
        );
    }

    #[test]
    fn a_mixed_case_exchange_id_is_sent_unchanged() {
        let rig = Rig::new();
        rig.http
            .on("api.hyperliquid.xyz/info", &minute_rows(NOON, 1));
        Hyperliquid::new(&rig.context())
            .fetch_candles(&CandleRequest::latest(
                &symbol("kPEPE"),
                Timeframe::MINUTE_1,
                1,
            ))
            .expect("candles");
        let sent = rig.http.sent();
        let body: Value = serde_json::from_str(sent[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(body["req"]["coin"], "kPEPE");
        assert_eq!(
            InstrumentId::new(DataSource::Hyperliquid, "kPEPE").key(),
            "HYPERLIQUID:kPEPE"
        );
    }

    #[test]
    fn an_inclusive_endpoint_extra_row_is_cut_to_the_newest_requested_candles() {
        let rig = Rig::new();
        rig.http
            .on("api.hyperliquid.xyz/info", &minute_rows(NOON, 3));
        let candles = Hyperliquid::new(&rig.context())
            .fetch_candles(&CandleRequest::latest(
                &symbol("HYPE"),
                Timeframe::MINUTE_1,
                2,
            ))
            .expect("candles");
        assert_eq!(candles.len(), 2);
        assert_eq!(candles[0].open_time, NOON - MINUTE);
        assert_eq!(candles[1].open_time, NOON);
    }

    #[test]
    fn history_pages_back_and_never_asks_past_the_five_thousand_candle_reach() {
        let rig = Rig::new();
        rig.http.on(
            "api.hyperliquid.xyz/info",
            &minute_rows(NOON - MINUTE, 4_000),
        );
        rig.http.on(
            "api.hyperliquid.xyz/info",
            &minute_rows(NOON - 4_001 * MINUTE, 1_000),
        );
        let venue = Hyperliquid::new(&rig.context());
        let candles = venue
            .fetch_candles(&CandleRequest::latest(
                &symbol("HYPE"),
                Timeframe::MINUTE_1,
                5_200,
            ))
            .expect("candles");
        assert_eq!(candles.len(), 4_000);
        assert_eq!(rig.http.sent().len(), 1);
        let oldest = candles[0].open_time;
        let older = venue
            .fetch_candles(&CandleRequest::between(
                &symbol("HYPE"),
                Timeframe::MINUTE_1,
                0,
                oldest,
                1_000,
            ))
            .expect("older page");
        assert_eq!(older.len(), 999);
        assert_eq!(rig.http.sent().len(), 2);
        let oldest = older[0].open_time;
        let exhausted = venue
            .fetch_candles(&CandleRequest::between(
                &symbol("HYPE"),
                Timeframe::MINUTE_1,
                0,
                oldest,
                100,
            ))
            .expect("past the reach");
        assert!(exhausted.is_empty());
        assert_eq!(rig.http.sent().len(), 2);
    }

    #[test]
    fn an_unknown_market_and_a_rate_limit_are_classified() {
        for (status, expected) in [
            (422, ErrorKind::UnknownSymbol),
            (429, ErrorKind::RateLimited),
        ] {
            let rig = Rig::new();
            rig.http.fail(
                "api.hyperliquid.xyz/info",
                crate::ports::http::Error::Status(status),
            );
            let error = Hyperliquid::new(&rig.context())
                .fetch_candles(&CandleRequest::latest(
                    &symbol("NOPE"),
                    Timeframe::HOUR_1,
                    5,
                ))
                .unwrap_err();
            assert_eq!(error.kind, expected);
        }
    }
}
