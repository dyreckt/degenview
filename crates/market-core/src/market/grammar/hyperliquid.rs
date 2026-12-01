//! Hyperliquid perpetuals are named by their base asset (`BTC`, `HYPE`), with a lower-case HIP-3
//! deployer prefix where one applies (`xyz:XYZ100`). They have no pair suffix: perps are margined
//! and quoted in USDC.

use super::SymbolGrammar;
use crate::exchange::Market;

pub struct Grammar;

impl SymbolGrammar for Grammar {
    fn id(&self, symbol: &str) -> String {
        fn asset_id(asset: &str) -> String {
            let has_lower = asset.chars().any(char::is_lowercase);
            let has_upper = asset.chars().any(char::is_uppercase);
            if has_lower && has_upper {
                // Hyperliquid has mixed-case ids such as kPEPE; their spelling is the market id.
                asset.to_owned()
            } else {
                asset.to_uppercase()
            }
        }
        match symbol.split_once(':') {
            Some((dex, asset)) => format!("{}:{}", dex.to_lowercase(), asset_id(asset)),
            None => asset_id(symbol),
        }
    }

    fn display(&self, symbol: &str) -> String {
        self.id(symbol)
    }

    fn base_asset(&self, symbol: &str) -> String {
        let id = self.id(symbol);
        id.rsplit_once(':')
            .map_or(id.as_str(), |(_, asset)| asset)
            .to_owned()
    }

    fn quote_asset(&self, _symbol: &str) -> Option<String> {
        Some("USDC".to_owned())
    }

    fn market(&self, _id: &str) -> Market {
        Market::Perpetual
    }

    fn short_name(&self, asset: &str, _market: Market) -> String {
        format!("{asset}.P")
    }

    fn split_pair<'a>(&self, _symbol: &'a str) -> Option<(&'a str, &'static str)> {
        None
    }

    fn listed_as(&self, needle: &str) -> String {
        let asset = needle.strip_suffix("USDC").unwrap_or(needle);
        asset.strip_suffix(".P").unwrap_or(asset).to_owned()
    }

    fn pair_symbol(&self, base: &str, quote: &str) -> Option<String> {
        (quote.eq_ignore_ascii_case("USDC")).then(|| self.id(base))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_normalize_simple_names_and_preserve_mixed_case_exchange_ids() {
        let grammar = Grammar;
        assert_eq!(grammar.id("hype"), "HYPE");
        assert_eq!(grammar.id("kPEPE"), "kPEPE");
        assert_eq!(grammar.id("KPEPE"), "KPEPE");
        assert_eq!(grammar.id("XYZ:xyz100"), "xyz:XYZ100");
        assert_eq!(grammar.base_asset("xyz:XYZ100"), "XYZ100");
        assert_eq!(grammar.quote_asset("HYPE").as_deref(), Some("USDC"));
        assert_eq!(grammar.market("HYPE"), Market::Perpetual);
        assert_eq!(grammar.short_name("HYPE", Market::Perpetual), "HYPE.P");
        assert_eq!(grammar.pair_symbol("hype", "usdc").as_deref(), Some("HYPE"));
        assert_eq!(grammar.pair_symbol("HYPE", "USDT"), None);
    }
}
