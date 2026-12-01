//! Hyperliquid's main perpetual-DEX market list and local symbol search.

use super::Hyperliquid;
use super::wire::refusal;
use crate::catalog::search::{self, ListedMarket};
use crate::error::ProviderError;
use crate::venue::search::{Found, SymbolSearch};
use degenview_market_core::DataSource;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    fn download_markets(&self) -> Result<Vec<Perpetual>, ProviderError> {
        parse_markets(&self.post(r#"{"type":"meta"}"#)?)
    }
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
        {"name":"xyz:XYZ100","szDecimals":4,"maxLeverage":20},
        {"name":"OLD","isDelisted":true}
    ]}"#;

    #[test]
    fn the_catalog_keeps_live_perpetuals_and_uses_the_exchange_names() {
        let markets = parse_markets(META).expect("markets");
        assert_eq!(
            markets
                .iter()
                .map(|market| market.id.as_str())
                .collect::<Vec<_>>(),
            ["BTC", "HYPE", "kPEPE", "xyz:XYZ100"]
        );
        assert_eq!(markets[3].sides(), Some(("XYZ100", "USDC")));
        assert!(parse_markets(r#"{}"#).is_err());
        assert!(parse_markets(r#""Unknown request""#).is_err());
    }

    #[test]
    fn hype_is_found_by_asset_and_pair_spellings_and_the_list_is_cached() {
        let rig = Rig::new();
        rig.http.on("api.hyperliquid.xyz/info", META);
        let venue = Hyperliquid::new(&rig.context());
        for query in ["hype", "HYPE", "HYPEUSDC", "hype/usdc"] {
            let found = venue.search_tickers(query).expect("search");
            assert!(found.hits.iter().any(|hit| hit.symbol == "HYPE"), "{query}");
            assert_eq!(found.order, Order::ranked("HYPE"));
            assert_eq!(found.cut, Cut::First(HITS));
        }
        venue.search_tickers("xyz100").expect("cached search");
        let mixed = venue.search_tickers("kpepe").expect("mixed-case search");
        assert_eq!(mixed.hits[0].symbol, "kPEPE");
        assert_eq!(rig.http.sent().len(), 1);
        assert_eq!(
            rig.http.sent()[0].body.as_deref(),
            Some(r#"{"type":"meta"}"#)
        );
    }
}
