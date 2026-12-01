//! Hyperliquid watchlist quotes from `metaAndAssetCtxs`: mark price, price one UTC day ago and
//! rolling 24-hour notional volume. This is public market data and requires no account.

use super::Hyperliquid;
use super::wire::refusal;
use crate::error::ProviderError;
use crate::venue::quotes::{Fetched, Outcome, QuoteRequest, QuoteSource};
use degenview_market_core::DataSource;
use degenview_market_core::exchange::Market;
use degenview_market_core::market::quote::{SourceQuote, VolumeKind};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn dex_of(id: &str) -> Option<&str> {
    id.split_once(':').map(|(dex, _)| dex)
}

impl QuoteSource for Hyperliquid {
    fn batch_size(&self, _: Market) -> usize {
        2_500
    }

    fn fetch_quotes(&self, _: Market, requests: &[QuoteRequest]) -> Result<Fetched, ProviderError> {
        let mut books: BTreeMap<Option<String>, Vec<&QuoteRequest>> = BTreeMap::new();
        for request in requests {
            let dex = dex_of(request.symbol.as_str()).map(str::to_owned);
            books.entry(dex).or_default().push(request);
        }
        let mut outcome = Outcome::default();
        for (dex, asked) in books {
            let query = match &dex {
                None => r#"{"type":"metaAndAssetCtxs"}"#.to_owned(),
                Some(dex) => json!({"type": "metaAndAssetCtxs", "dex": dex}).to_string(),
            };
            let answer = self
                .post_with(&query, &[], crate::ports::http::Retry::Never)
                .and_then(|body| parse_contexts(&body));
            match answer {
                Ok(all) => {
                    for request in asked {
                        let id = request.symbol.as_str();
                        if let Some((_, quote)) = all.iter().find(|(name, _)| name == id) {
                            outcome.quotes.insert(id.to_owned(), *quote);
                        }
                    }
                }
                Err(error) => outcome.failed.push((
                    asked
                        .iter()
                        .map(|request| request.symbol.as_str().to_owned())
                        .collect(),
                    error,
                )),
            }
        }
        Ok(outcome.into())
    }
}

pub(super) fn parse_contexts(body: &str) -> Result<Vec<(String, SourceQuote)>, ProviderError> {
    if let Some(error) = refusal(body) {
        return Err(error);
    }
    let value: Value = serde_json::from_str(body)
        .map_err(|error| ProviderError::malformed(DataSource::Hyperliquid, error))?;
    let rows = value.as_array().ok_or_else(|| {
        ProviderError::malformed(DataSource::Hyperliquid, "expected meta and asset contexts")
    })?;
    if rows.len() != 2 {
        return Err(ProviderError::malformed(
            DataSource::Hyperliquid,
            "expected meta and asset contexts",
        ));
    }
    let universe = rows[0]
        .get("universe")
        .and_then(Value::as_array)
        .ok_or_else(|| ProviderError::malformed(DataSource::Hyperliquid, "expected a universe"))?;
    let contexts = rows[1].as_array().ok_or_else(|| {
        ProviderError::malformed(DataSource::Hyperliquid, "expected asset contexts")
    })?;
    if universe.len() != contexts.len() {
        return Err(ProviderError::malformed(
            DataSource::Hyperliquid,
            "meta and asset context lengths differ",
        ));
    }
    Ok(universe
        .iter()
        .zip(contexts)
        .filter_map(|(market, context)| {
            let id = market.get("name")?.as_str()?.to_owned();
            let quote = parse_context(&id, context).ok()?;
            Some((id, quote))
        })
        .collect())
}

pub(super) fn parse_context(id: &str, value: &Value) -> Result<SourceQuote, ProviderError> {
    let number = |key: &str| -> Option<f64> {
        value
            .get(key)
            .and_then(Value::as_str)
            .and_then(|text| text.parse().ok())
    };
    let price = number("markPx")
        .filter(|price| *price > 0.0)
        .ok_or_else(|| {
            ProviderError::malformed(
                DataSource::Hyperliquid,
                format!("invalid {id} context field markPx"),
            )
        })?;
    let volume = number("dayNtlVlm");
    Ok(SourceQuote {
        price,
        previous_day_price: number("prevDayPx").filter(|price| *price > 0.0),
        volume_24h: volume,
        volume_kind: volume.map(|_| VolumeKind::QuoteCurrency),
        timestamp_ms: None,
        extended: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::fakes::Rig;

    const ANSWER: &str = r#"[
        {"universe":[{"name":"BTC"},{"name":"HYPE"}]},
        [
            {"markPx":"90000.0","prevDayPx":"88000.0","dayNtlVlm":"1000000.0"},
            {"markPx":"31.25","prevDayPx":"30.0","dayNtlVlm":"123456.7"}
        ]
    ]"#;

    #[test]
    fn reads_the_requested_quotes_from_parallel_meta_and_context_arrays() {
        let rig = Rig::new();
        rig.http.on("api.hyperliquid.xyz/info", ANSWER);
        let requests = vec![
            QuoteRequest::plain(DataSource::Hyperliquid, "hype"),
            QuoteRequest::plain(DataSource::Hyperliquid, "BTC"),
            QuoteRequest::plain(DataSource::Hyperliquid, "NOPE"),
        ];
        let fetched = Hyperliquid::new(&rig.context())
            .fetch_quotes(Market::Perpetual, &requests)
            .expect("quotes");
        assert_eq!(fetched.outcome.quotes.len(), 2);
        let hype = &fetched.outcome.quotes["HYPE"];
        assert_eq!(hype.price, 31.25);
        assert_eq!(hype.previous_day_price, Some(30.0));
        assert_eq!(hype.volume_24h, Some(123_456.7));
        assert!(fetched.outcome.quotes.contains_key("BTC"));
        assert_eq!(rig.http.sent().len(), 1);
        assert!(parse_contexts("[]").is_err());
        assert!(parse_contexts(r#"[{"universe":[]},[{"markPx":"1"}]]"#).is_err());
    }

    #[test]
    fn hip3_markets_query_their_own_dex_and_isolate_failures() {
        let rig = Rig::new();
        let xyz = r#"[
            {"universe":[{"name":"xyz:XYZ100"},{"name":"xyz:VIX"}]},
            [
                {"markPx":"6978.6","prevDayPx":"7165.2","dayNtlVlm":"735223786.8"},
                {"markPx":"0","prevDayPx":"20.0","dayNtlVlm":"0.0"}
            ]
        ]"#;
        rig.http
            .on("api.hyperliquid.xyz/info", ANSWER)
            .fail(
                "api.hyperliquid.xyz/info",
                crate::ports::http::Error::Status(500),
            )
            .on("api.hyperliquid.xyz/info", xyz);
        let requests = vec![
            QuoteRequest::plain(DataSource::Hyperliquid, "HYPE"),
            QuoteRequest::plain(DataSource::Hyperliquid, "bad:FOO"),
            QuoteRequest::plain(DataSource::Hyperliquid, "XYZ:xyz100"),
            QuoteRequest::plain(DataSource::Hyperliquid, "xyz:VIX"),
        ];
        let fetched = Hyperliquid::new(&rig.context())
            .fetch_quotes(Market::Perpetual, &requests)
            .expect("quotes");
        assert_eq!(fetched.outcome.quotes.len(), 2);
        assert_eq!(fetched.outcome.quotes["HYPE"].price, 31.25);
        assert_eq!(fetched.outcome.quotes["xyz:XYZ100"].price, 6978.6);
        assert!(!fetched.outcome.quotes.contains_key("xyz:VIX"));
        assert_eq!(fetched.outcome.failed.len(), 1);
        assert_eq!(fetched.outcome.failed[0].0, vec!["bad:FOO".to_owned()]);
        let sent = rig.http.sent();
        assert_eq!(sent.len(), 3);
        assert_eq!(
            sent[0].body.as_deref(),
            Some(r#"{"type":"metaAndAssetCtxs"}"#)
        );
        assert_eq!(
            serde_json::from_str::<Value>(sent[1].body.as_deref().unwrap()).unwrap(),
            json!({"type": "metaAndAssetCtxs", "dex": "bad"})
        );
        assert_eq!(
            serde_json::from_str::<Value>(sent[2].body.as_deref().unwrap()).unwrap(),
            json!({"type": "metaAndAssetCtxs", "dex": "xyz"})
        );
    }
}
