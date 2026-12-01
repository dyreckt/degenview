//! Hyperliquid's read-only `/info` POSTs and their HTTP error classification.

use super::{Hyperliquid, INFO_URL};
use crate::error::{ErrorKind, ProviderError, Statuses};
use crate::ports::http::{Request, Retry};
use degenview_market_core::DataSource;
use serde_json::Value;

/// A 400 or 422 on a request naming a coin means that market is not listed. A regional refusal is
/// told apart from a transport failure; 429 is classified by the shared HTTP port.
pub(crate) const MARKET_STATUSES: Statuses = &[
    (400, ErrorKind::UnknownSymbol),
    (403, ErrorKind::Blocked),
    (422, ErrorKind::UnknownSymbol),
];

impl Hyperliquid {
    pub(crate) fn post(&self, body: &str) -> Result<String, ProviderError> {
        self.post_with(body, &[], Retry::Transient)
    }

    pub(crate) fn post_with(
        &self,
        body: &str,
        statuses: Statuses,
        retry: Retry,
    ) -> Result<String, ProviderError> {
        self.http.fetch(
            DataSource::Hyperliquid,
            &Request::post_json(INFO_URL, body)
                .statuses(statuses)
                .retry(retry),
        )
    }
}

/// `/info` returns errors as a JSON string on some failures. Successful candle and market answers
/// are arrays or objects, so a string is a provider refusal rather than malformed market data.
pub(crate) fn refusal(body: &str) -> Option<ProviderError> {
    let value: Value = serde_json::from_str(body).ok()?;
    let message = value.as_str()?;
    let kind = if message.to_lowercase().contains("too many") {
        ErrorKind::RateLimited
    } else {
        ErrorKind::Refused(Some(message.to_owned()))
    };
    Some(ProviderError::new(DataSource::Hyperliquid, kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::fakes::Rig;

    #[test]
    fn a_json_error_string_is_a_refusal_and_a_rate_limit_is_recognised() {
        assert_eq!(
            refusal(r#""Unknown coin""#).unwrap().kind,
            ErrorKind::Refused(Some("Unknown coin".to_owned()))
        );
        assert_eq!(
            refusal(r#""Too many requests""#).unwrap().kind,
            ErrorKind::RateLimited
        );
        assert!(refusal("[]").is_none());
        assert!(refusal("not json").is_none());
    }

    #[test]
    fn posts_public_json_and_classifies_an_unknown_coin() {
        let rig = Rig::new();
        rig.http.on("api.hyperliquid.xyz/info", "[]");
        let venue = Hyperliquid::new(&rig.context());
        venue.post(r#"{"type":"meta"}"#).expect("answer");
        let sent = rig.http.sent();
        assert_eq!(sent[0].body.as_deref(), Some(r#"{"type":"meta"}"#));
        assert_eq!(
            sent[0].headers,
            [("Content-Type".to_owned(), "application/json".to_owned())]
        );

        let rig = Rig::new();
        rig.http.fail(
            "api.hyperliquid.xyz/info",
            crate::ports::http::Error::Status(422),
        );
        assert_eq!(
            Hyperliquid::new(&rig.context())
                .post_with("{}", MARKET_STATUSES, Retry::Never)
                .unwrap_err()
                .kind,
            ErrorKind::UnknownSymbol
        );
    }
}
