//! Hyperliquid's public `activeAssetCtx` websocket: each market's current mark price, previous-day
//! price and rolling notional volume. REST remains the quiet-market fallback.

use super::quotes::parse_context;
use super::{Hyperliquid, SOCKET_HOST, SOCKET_URL};
use crate::venue::socket::{Keepalive, Session};
use crate::venue::streams::{QuoteStream, StreamTick, TickParser};
use degenview_market_core::{DataSource, VenueSymbol};
use serde_json::{Value, json};
use std::time::Duration;

fn session(products: &[VenueSymbol]) -> Session {
    Session {
        url: SOCKET_URL.to_owned(),
        host: SOCKET_HOST.to_owned(),
        port: 443,
        subscribe: products
            .iter()
            .map(|product| {
                json!({
                    "method":"subscribe",
                    "subscription":{"type":"activeAssetCtx","coin":product.as_str()}
                })
                .to_string()
            })
            .collect(),
        max_data_silence: Duration::from_secs(600),
        keepalive: Keepalive::Frame,
    }
}

fn parse_tick(text: &str) -> Option<StreamTick> {
    let value: Value = serde_json::from_str(text).ok()?;
    if value.get("channel")?.as_str()? != "activeAssetCtx" {
        return None;
    }
    let data = value.get("data")?;
    let product_id = DataSource::Hyperliquid.display_symbol(data.get("coin")?.as_str()?);
    let quote = parse_context(&product_id, data.get("ctx")?).ok()?;
    Some(StreamTick {
        source: DataSource::Hyperliquid,
        product_id,
        quote,
    })
}

impl QuoteStream for Hyperliquid {
    fn open(&self, products: &[VenueSymbol]) -> (Session, TickParser) {
        (session(products), |text| {
            parse_tick(text).into_iter().collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use degenview_market_core::market::quote::VolumeKind;

    #[test]
    fn subscribes_each_coin_and_parses_its_asset_context() {
        let products = vec![VenueSymbol::new(DataSource::Hyperliquid, "hype")];
        let session = session(&products);
        assert_eq!(session.url, SOCKET_URL);
        assert_eq!(
            serde_json::from_str::<Value>(&session.subscribe[0]).unwrap(),
            json!({"method":"subscribe","subscription":{"type":"activeAssetCtx","coin":"HYPE"}})
        );
        let tick = parse_tick(r#"{"channel":"activeAssetCtx","data":{"coin":"HYPE","ctx":{"markPx":"31.25","prevDayPx":"30.0","dayNtlVlm":"123456.7"}}}"#).expect("tick");
        assert_eq!(tick.source, DataSource::Hyperliquid);
        assert_eq!(tick.product_id, "HYPE");
        assert_eq!(tick.quote.price, 31.25);
        assert_eq!(tick.quote.previous_day_price, Some(30.0));
        assert_eq!(tick.quote.volume_kind, Some(VolumeKind::QuoteCurrency));
        assert!(parse_tick(r#"{"channel":"subscriptionResponse","data":{}}"#).is_none());
        let (_, parse) =
            Hyperliquid::new(&crate::ports::fakes::Rig::new().context()).open(&products);
        assert_eq!(
            parse(
                r#"{"channel":"activeAssetCtx","data":{"coin":"HYPE","ctx":{"markPx":"31.25","prevDayPx":"30.0","dayNtlVlm":"123456.7"}}}"#
            ),
            vec![tick]
        );
        assert!(parse(r#"{"channel":"subscriptionResponse","data":{}}"#).is_empty());
    }
}
