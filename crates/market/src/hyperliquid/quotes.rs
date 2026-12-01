//! Hyperliquid watchlist quotes from `metaAndAssetCtxs`: mark price, price one UTC day ago and
//! rolling 24-hour notional volume. This is public market data and requires no account.

use super::Hyperliquid;
use super::wire::refusal;
use crate::error::ProviderError;
use crate::venue::quotes::{Fetched, QuoteRequest, QuoteSource};
use degenview_market_core::DataSource;
use degenview_market_core::exchange::Market;
use degenview_market_core::market::quote::{SourceQuote, VolumeKind};
use serde_json::Value;
use std::collections::HashMap;

impl QuoteSource for Hyperliquid {
    fn batch_size(&self, _: Market) -> usize {
        2_500
    }

    fn fetch_quotes(&self, _: Market, requests: &[QuoteRequest]) -> Result<Fetched, ProviderError> {
        let body = self.post_with(
            r#"{"type":"metaAndAssetCtxs"}"#,
            &[],
            crate::ports::http::Retry::Never,
        )?;
        let all = parse_contexts(&body)?;
        Ok(Fetched::from_quotes(
            requests
                .iter()
                .filter_map(|request| {
                    let id = request.symbol.as_str();
                    all.iter()
                        .find(|(candidate, _)| candidate == id)
                        .map(|(_, quote)| (id.to_owned(), *quote))
                })
                .collect::<HashMap<_, _>>(),
        ))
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
    universe
        .iter()
        .zip(contexts)
        .map(|(market, context)| {
            let id = market
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ProviderError::malformed(DataSource::Hyperliquid, "missing market name")
                })?
                .to_owned();
            Ok((id.clone(), parse_context(&id, context)?))
        })
        .collect()
}

pub(super) fn parse_context(id: &str, value: &Value) -> Result<SourceQuote, ProviderError> {
    let number = |key: &str| -> Result<f64, ProviderError> {
        value
            .get(key)
            .and_then(Value::as_str)
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| {
                ProviderError::malformed(
                    DataSource::Hyperliquid,
                    format!("invalid {id} context field {key}"),
                )
            })
    };
    Ok(SourceQuote {
        price: number("markPx")?,
        previous_day_price: Some(number("prevDayPx")?),
        volume_24h: Some(number("dayNtlVlm")?),
        volume_kind: Some(VolumeKind::QuoteCurrency),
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
}
