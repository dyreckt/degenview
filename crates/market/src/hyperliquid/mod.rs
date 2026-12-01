//! Hyperliquid perpetuals. Public market-data endpoints, no key and no trading capability.
//!
//! `klines` reads and pages candles, `catalog` lists the main and HIP-3 perpetual DEXes, `quotes`
//! supplies watchlist prices, and `candle_stream` / `quote_stream` describe its public websocket
//! feeds.

mod candle_stream;
mod catalog;
mod klines;
mod quote_stream;
mod quotes;
mod wire;

use self::catalog::Perpetual;
use super::catalog::Catalog;
use super::ports::clock::Clock;
use super::ports::context::MarketContext;
use super::ports::http::Http;
use super::venue::Venue;
use super::venue::candles::Candles;
use super::venue::info::{Caching, VenueInfo};
use super::venue::quotes::QuoteSource;
use super::venue::search::SymbolSearch;
use super::venue::streams::{CandleStream, QuoteStream};
use degenview_market_core::{DataSource, Listing};
use std::sync::Arc;

pub(crate) const INFO_URL: &str = "https://api.hyperliquid.xyz/info";
pub(crate) const SOCKET_URL: &str = "wss://api.hyperliquid.xyz/ws";
pub(crate) const SOCKET_HOST: &str = "api.hyperliquid.xyz";

pub struct Hyperliquid {
    http: Arc<dyn Http>,
    clock: Arc<dyn Clock>,
    /// Every non-delisted market on Hyperliquid's main and HIP-3 perpetual DEXes, refreshed at most
    /// once a day.
    catalog: Catalog<Perpetual>,
}

impl Hyperliquid {
    pub fn new(context: &MarketContext) -> Self {
        Self {
            http: context.http.clone(),
            clock: context.clock.clone(),
            catalog: Catalog::new(
                Listing::HYPERLIQUID_PERPETUAL,
                "catalog_hyperliquid",
                context,
            ),
        }
    }
}

static INFO: VenueInfo = VenueInfo {
    id: DataSource::Hyperliquid,
    caching: Caching::WhenFolded,
    pace: None,
};

impl Venue for Hyperliquid {
    fn info(&self) -> &'static VenueInfo {
        &INFO
    }

    fn candles(&self) -> Candles<'_> {
        Candles::Ranged(self)
    }

    fn search(&self) -> &dyn SymbolSearch {
        self
    }

    fn quotes(&self) -> Option<&dyn QuoteSource> {
        Some(self)
    }

    fn candle_stream(&self) -> Option<&dyn CandleStream> {
        Some(self)
    }

    fn quote_stream(&self) -> Option<&dyn QuoteStream> {
        Some(self)
    }
}
