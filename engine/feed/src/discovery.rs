//! Find the token IDs to subscribe to, via Polymarket's Gamma REST API.
//! `GET /markets?closed=false&order=volume24hr&ascending=false&limit=100&offset=N`
//! (the server caps `limit` at 100; `closed=false` is the documented default).

use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::HashSet;
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Market {
    /// A JSON array encoded *inside a JSON string*, e.g. `"[\"123\", \"456\"]"`.
    clob_token_ids: Option<String>,
    accepting_orders: Option<bool>,
    enable_order_book: Option<bool>,
}

/// Token IDs of the tradable markets in one Gamma response page, plus how
/// many markets on the page were usable.
pub fn extract_tokens(page: &[u8]) -> Result<(Vec<String>, usize)> {
    let markets: Vec<Market> = serde_json::from_slice(page).context("gamma response is not a market array")?;
    let mut tokens = Vec::new();
    let mut usable = 0;
    for m in markets {
        if m.accepting_orders != Some(true) || m.enable_order_book != Some(true) {
            continue;
        }
        let Some(raw) = m.clob_token_ids else { continue };
        // A single malformed market must not abort discovery.
        let Ok(ids) = serde_json::from_str::<Vec<String>>(&raw) else { continue };
        if ids.is_empty() {
            continue;
        }
        usable += 1;
        tokens.extend(ids);
    }
    Ok((tokens, usable))
}

/// Token IDs (both outcomes) of the `top_n` tradable markets by 24h volume.
pub async fn top_token_ids(gamma_base: &str, top_n: usize) -> Result<Vec<String>> {
    const PAGE: usize = 100;
    const MAX_PAGES: usize = 30;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("longshot-recorder/0.1")
        .build()
        .context("building http client")?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut markets = 0;
    for page_no in 0..MAX_PAGES {
        let url = format!(
            "{}/markets?closed=false&order=volume24hr&ascending=false&limit={PAGE}&offset={}",
            gamma_base.trim_end_matches('/'),
            page_no * PAGE
        );
        let body = client
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?
            .error_for_status()
            .with_context(|| format!("GET {url}"))?
            .bytes()
            .await
            .context("reading gamma body")?;
        let (tokens, usable) = extract_tokens(&body)?;
        let raw_count = serde_json::from_slice::<Vec<serde_json::Value>>(&body).map(|v| v.len()).unwrap_or(0);
        for t in tokens {
            if seen.insert(t.clone()) {
                out.push(t);
            }
        }
        markets += usable;
        if markets >= top_n || raw_count < PAGE {
            break;
        }
        // Gamma allows 300 req / 10 s on /markets; stay far below it.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    anyhow::ensure!(!out.is_empty(), "gamma returned no tradable markets");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_tokens_from_tradable_markets_only() {
        let page = br#"[
          {"clobTokenIds":"[\"11\",\"12\"]","acceptingOrders":true,"enableOrderBook":true,"question":"x"},
          {"clobTokenIds":"[\"21\",\"22\"]","acceptingOrders":false,"enableOrderBook":true},
          {"clobTokenIds":"[\"31\",\"32\"]","acceptingOrders":true,"enableOrderBook":false},
          {"clobTokenIds":null,"acceptingOrders":true,"enableOrderBook":true},
          {"acceptingOrders":true,"enableOrderBook":true},
          {"clobTokenIds":"not json","acceptingOrders":true,"enableOrderBook":true},
          {"clobTokenIds":"[]","acceptingOrders":true,"enableOrderBook":true},
          {"clobTokenIds":"[\"41\",\"42\"]","acceptingOrders":true,"enableOrderBook":true}
        ]"#;
        let (tokens, usable) = extract_tokens(page).unwrap();
        assert_eq!(tokens, vec!["11", "12", "41", "42"]);
        assert_eq!(usable, 2);
    }

    #[test]
    fn non_array_response_is_an_error() {
        assert!(extract_tokens(br#"{"error":"nope"}"#).is_err());
    }
}
