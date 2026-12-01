//! Hyperliquid's main and HIP-3 perpetual-DEX market list and local symbol search.

use super::Hyperliquid;
use super::wire::refusal;
use crate::catalog::search::{self, ListedMarket};
use crate::error::ProviderError;
use crate::venue::search::{Found, SymbolSearch};
use degenview_market_core::DataSource;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

impl SymbolSearch for Hyperliquid {
    fn search_tickers(&self, query: &str) -> Result<Found, ProviderError> {
        search::find(query, || self.catalog.get(|| self.download_markets()))
    }
}

/// One tradable perpetual. Hyperliquid names it by asset rather than by a `BASEQUOTE` pair.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Perpetual {
    id: String,
}

impl ListedMarket for Perpetual {
    const SOURCE: DataSource = DataSource::Hyperliquid;

    fn id(&self) -> &str {
        &self.id
    }

    fn sides(&self) -> Option<(&str, &str)> {
        // Splitting a HIP-3 id returns borrowed views of its asset and the fixed USDC quote.
        let base = self
            .id
            .rsplit_once(':')
            .map_or(self.id.as_str(), |(_, base)| base);
        Some((base, "USDC"))
    }
}

impl Hyperliquid {
    /// Every perpetual across the main DEX and all HIP-3 DEXes, or the error of the first query
    /// that failed so a partial catalog is never cached for a day.
    fn download_markets(&self) -> Result<Vec<Perpetual>, ProviderError> {
        let mut markets = parse_markets(&self.post(r#"{"type":"meta"}"#)?)?;
        for dex in parse_dexes(&self.post(r#"{"type":"perpDexs"}"#)?)? {
            let body = json!({"type": "meta", "dex": dex}).to_string();
            markets.extend(parse_markets(&self.post(&body)?)?);
        }
        Ok(markets)
    }
}

/// The names of the HIP-3 DEXes in a `perpDexs` answer: a JSON array opening with `null` for the
/// main DEX.
fn parse_dexes(body: &str) -> Result<Vec<String>, ProviderError> {
    if let Some(error) = refusal(body) {
        return Err(error);
    }
    let value: Value = serde_json::from_str(body)
        .map_err(|error| ProviderError::malformed(DataSource::Hyperliquid, error))?;
    Ok(value
        .as_array()
        .ok_or_else(|| ProviderError::malformed(DataSource::Hyperliquid, "expected a dex list"))?
        .iter()
        .filter_map(|dex| dex.get("name")?.as_str().filter(|name| !name.is_empty()))
        .map(str::to_owned)
        .collect())
}

fn parse_markets(body: &str) -> Result<Vec<Perpetual>, ProviderError> {
    if let Some(error) = refusal(body) {
        return Err(error);
    }
    let value: Value = serde_json::from_str(body)
        .map_err(|error| ProviderError::malformed(DataSource::Hyperliquid, error))?;
    Ok(value
        .get("universe")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            ProviderError::malformed(DataSource::Hyperliquid, "expected a perpetual universe")
        })?
        .iter()
        .filter(|row| row.get("isDelisted").and_then(Value::as_bool) != Some(true))
        .filter_map(|row| {
            Some(Perpetual {
                // The exchange's spelling is the identity: kPEPE and KPEPE are not interchangeable.
                id: row.get("name")?.as_str()?.to_owned(),
            })
        })
        .filter(|market| !market.id.is_empty())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::search::HITS;
    use crate::ports::fakes::Rig;
    use crate::venue::search::{Cut, Order};

    const META: &str = r#"{"universe":[
        {"name":"BTC","szDecimals":5,"maxLeverage":40},
        {"name":"HYPE","szDecimals":2,"maxLeverage":10},
        {"name":"kPEPE","szDecimals":0,"maxLeverage":10},
        {"name":"OLD","isDelisted":true}
    ]}"#;

    const PERP_DEXS: &str = r#"[null,{"name":"xyz"},{"name":""}]"#;

    const XYZ_META: &str = r#"{"universe":[
        {"name":"xyz:XYZ100","szDecimals":4,"maxLeverage":20}
    ]}"#;

    #[test]
    fn the_catalog_keeps_live_perpetuals_and_uses_the_exchange_names() {
        let markets = parse_markets(META).expect("markets");
        assert_eq!(
            markets
                .iter()
                .map(|market| market.id.as_str())
                .collect::<Vec<_>>(),
            ["BTC", "HYPE", "kPEPE"]
        );
        let hip3 = parse_markets(XYZ_META).expect("hip3");
        assert_eq!(hip3[0].sides(), Some(("XYZ100", "USDC")));
        assert_eq!(parse_dexes(PERP_DEXS).expect("dexes"), ["xyz"]);
        assert!(parse_dexes(r#"{}"#).is_err());
        assert!(parse_dexes(r#""Unknown request""#).is_err());
        assert!(parse_markets(r#"{}"#).is_err());
        assert!(parse_markets(r#""Unknown request""#).is_err());
    }

    #[test]
    fn hype_is_found_by_asset_and_pair_spellings_and_the_list_is_cached() {
        let rig = Rig::new();
        rig.http
            .on("api.hyperliquid.xyz/info", META)
            .on("api.hyperliquid.xyz/info", PERP_DEXS)
            .on("api.hyperliquid.xyz/info", XYZ_META);
        let venue = Hyperliquid::new(&rig.context());
        for query in ["hype", "HYPE", "HYPEUSDC", "hype/usdc"] {
            let found = venue.search_tickers(query).expect("search");
            assert!(found.hits.iter().any(|hit| hit.symbol == "HYPE"), "{query}");
            assert_eq!(found.order, Order::ranked("HYPE"));
            assert_eq!(found.cut, Cut::First(HITS));
        }
        let hip3 = venue.search_tickers("xyz100").expect("cached search");
        assert_eq!(hip3.hits[0].symbol, "xyz:XYZ100");
        let mixed = venue.search_tickers("kpepe").expect("mixed-case search");
        assert_eq!(mixed.hits[0].symbol, "kPEPE");
        let sent = rig.http.sent();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0].body.as_deref(), Some(r#"{"type":"meta"}"#));
        assert_eq!(sent[1].body.as_deref(), Some(r#"{"type":"perpDexs"}"#));
        assert_eq!(
            serde_json::from_str::<Value>(sent[2].body.as_deref().unwrap()).unwrap(),
            json!({"type": "meta", "dex": "xyz"})
        );
    }
}
