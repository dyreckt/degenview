//! Hyperliquid's public `candle` websocket subscriptions. Each market gets its own request, so an
//! invalid or delisted coin cannot silence its neighbours. Protocol-level ping/pong keeps the
//! connection alive through quiet markets.

use super::klines::{interval, parse_row};
use super::{Hyperliquid, SOCKET_HOST, SOCKET_URL};
use crate::venue::socket::{Keepalive, Session};
use crate::venue::streams::{CandleSockets, CandleStream};
use degenview_market_core::{DataSource, Kline, Listing, Timeframe, VenueSymbol};
use serde_json::{Value, json};
use std::time::Duration;

fn session(symbols: &[VenueSymbol], base: Timeframe) -> Option<Session> {
    let interval = interval(base)?;
    Some(Session {
        url: SOCKET_URL.to_owned(),
        host: SOCKET_HOST.to_owned(),
        port: 443,
        subscribe: symbols
            .iter()
            .map(|symbol| {
                json!({
                    "method": "subscribe",
                    "subscription": {"type":"candle","coin":symbol.as_str(),"interval":interval}
                })
                .to_string()
            })
            .collect(),
        max_data_silence: Duration::from_secs(600),
        keepalive: Keepalive::Frame,
    })
}

/// The documented shape is `{"channel":"candle","data":Candle[]}`; deployed feeds have also sent
/// one candle object directly. Both carry the running totals of the forming candle.
fn parse_kline(text: &str) -> Option<(String, Kline)> {
    let value: Value = serde_json::from_str(text).ok()?;
    if value.get("channel")?.as_str()? != "candle" {
        return None;
    }
    let data = value.get("data")?;
    let row = data
        .as_array()
        .and_then(|rows| rows.first())
        .unwrap_or(data);
    let symbol = DataSource::Hyperliquid.display_symbol(row.get("s")?.as_str()?);
    Some((symbol, parse_row(row).ok()?))
}

const LISTINGS: [Listing; 1] = [Listing::HYPERLIQUID_PERPETUAL];

impl CandleStream for Hyperliquid {
    fn listings(&self) -> &'static [Listing] {
        &LISTINGS
    }

    fn open(&self, _: Listing, symbols: &[VenueSymbol], base: Timeframe) -> Option<CandleSockets> {
        Some(CandleSockets::text(
            vec![session(symbols, base)?],
            parse_kline,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbols(texts: &[&str]) -> Vec<VenueSymbol> {
        texts
            .iter()
            .map(|text| VenueSymbol::new(DataSource::Hyperliquid, text))
            .collect()
    }

    #[test]
    fn subscribes_each_canonical_coin_at_the_chart_base_interval() {
        let feed = session(&symbols(&["hype", "XYZ:xyz100"]), Timeframe::HOUR_4).unwrap();
        assert_eq!(feed.url, SOCKET_URL);
        let messages: Vec<Value> = feed
            .subscribe
            .iter()
            .map(|message| serde_json::from_str(message).unwrap())
            .collect();
        assert_eq!(
            messages,
            [
                json!({"method":"subscribe","subscription":{"type":"candle","coin":"HYPE","interval":"4h"}}),
                json!({"method":"subscribe","subscription":{"type":"candle","coin":"xyz:XYZ100","interval":"4h"}})
            ]
        );
        assert!(session(&symbols(&["HYPE"]), Timeframe::parse("3D").unwrap()).is_none());
        let mixed = session(&symbols(&["kPEPE"]), Timeframe::HOUR_1).unwrap();
        assert!(mixed.subscribe[0].contains(r#""coin":"kPEPE""#));
    }

    #[test]
    fn parses_object_and_array_pushes_and_ignores_other_channels() {
        for data in [
            r#"{"t":1794913200000,"T":1794916799999,"s":"HYPE","i":"1h","o":"30","h":"32","l":"29","c":"31","v":"929.6","n":12}"#,
            r#"[{"t":1794913200000,"T":1794916799999,"s":"HYPE","i":"1h","o":"30","h":"32","l":"29","c":"31","v":"929.6","n":12}]"#,
        ] {
            let text = format!(r#"{{"channel":"candle","data":{data}}}"#);
            let (symbol, candle) = parse_kline(&text).expect("candle");
            assert_eq!(symbol, "HYPE");
            assert_eq!(candle.close, 31.0);
            assert_eq!(candle.volume, 929.6);
        }
        for ignored in [
            r#"{"channel":"subscriptionResponse","data":{}}"#,
            r#"{"channel":"pong"}"#,
            r#"{"channel":"candle","data":[]}"#,
            "not json",
        ] {
            assert!(parse_kline(ignored).is_none(), "{ignored}");
        }
    }
}
