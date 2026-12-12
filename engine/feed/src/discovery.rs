//! Find the token IDs to subscribe to, via Polymarket's Gamma REST API, and
//! keep the labels (question, outcome, tick size, ...) that go with them.
//! `GET /markets?closed=false&order=volume24hr&ascending=false&limit=100&offset=N`
//! (the server caps `limit` at 100; `closed=false` is the documented default).

use anyhow::{Context, Result};
use longshot_common::meta::TokenMeta;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Market {
    id: Option<Value>,
    question: Option<String>,
    condition_id: Option<String>,
    slug: Option<String>,
    /// A JSON array encoded *inside a JSON string*, e.g. `"[\"Yes\", \"No\"]"`.
    outcomes: Option<String>,
    /// Same encoding, e.g. `"[\"123\", \"456\"]"`.
    clob_token_ids: Option<String>,
    end_date: Option<String>,
    order_price_min_tick_size: Option<Value>,
    active: Option<bool>,
    closed: Option<bool>,
    accepting_orders: Option<bool>,
    enable_order_book: Option<bool>,
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// What one Gamma page yielded.
pub struct Page {
    /// `(token_id, labels)` for every outcome of every tradable market, in page order.
    pub tokens: Vec<(String, TokenMeta)>,
    /// How many markets on the page were usable.
    pub usable_markets: usize,
}

pub fn extract(page: &[u8]) -> Result<Page> {
    let markets: Vec<Market> = serde_json::from_slice(page).context("gamma response is not a market array")?;
    let mut tokens = Vec::new();
    let mut usable_markets = 0;
    for m in markets {
        if m.accepting_orders != Some(true) || m.enable_order_book != Some(true) {
            continue;
        }
        let Some(raw) = m.clob_token_ids.as_deref() else { continue };
        // A single malformed market must not abort discovery.
        let Ok(ids) = serde_json::from_str::<Vec<String>>(raw) else { continue };
        if ids.is_empty() {
            continue;
        }
        let outcomes: Vec<String> = m.outcomes.as_deref().and_then(|o| serde_json::from_str(o).ok()).unwrap_or_default();
        usable_markets += 1;
        for (i, id) in ids.into_iter().enumerate() {
            let meta = TokenMeta {
                question: m.question.clone(),
                market_id: m.id.as_ref().and_then(text),
                condition_id: m.condition_id.clone(),
                slug: m.slug.clone(),
                outcome: outcomes.get(i).cloned(),
                end_date: m.end_date.clone(),
                tick_size: m.order_price_min_tick_size.as_ref().and_then(text),
                active: m.active,
                closed: m.closed,
            };
            tokens.push((id, meta));
        }
    }
    Ok(Page { tokens, usable_markets })
}

/// Everything discovery learned, ready to subscribe with and to save as labels.
pub struct Discovery {
    /// Token ids in volume-rank order, de-duplicated.
    pub tokens: Vec<String>,
    pub labels: BTreeMap<String, TokenMeta>,
    /// The exact response bodies, as received.
    pub raw_pages: Vec<String>,
}

/// Token IDs (both outcomes) of the `top_n` tradable markets by 24h volume.
pub async fn discover(gamma_base: &str, top_n: usize) -> Result<Discovery> {
    const PAGE: usize = 100;
    const MAX_PAGES: usize = 30;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("longshot-recorder/0.1")
        .build()
        .context("building http client")?;
    let mut seen = HashSet::new();
    let mut d = Discovery { tokens: Vec::new(), labels: BTreeMap::new(), raw_pages: Vec::new() };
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
        let page = extract(&body)?;
        let raw_count = serde_json::from_slice::<Vec<serde_json::Value>>(&body).map(|v| v.len()).unwrap_or(0);
        for (id, meta) in page.tokens {
            if seen.insert(id.clone()) {
                d.labels.insert(id.clone(), meta);
                d.tokens.push(id);
            }
        }
        markets += page.usable_markets;
        d.raw_pages.push(String::from_utf8(body.to_vec()).context("gamma body is not UTF-8")?);
        if markets >= top_n || raw_count < PAGE {
            break;
        }
        // Gamma allows 300 req / 10 s on /markets; stay far below it.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    anyhow::ensure!(!d.tokens.is_empty(), "gamma returned no tradable markets");
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &[u8] = br#"[
      {"id":"9","question":"Q1?","conditionId":"0xc1","slug":"q1","outcomes":"[\"Yes\",\"No\"]","clobTokenIds":"[\"11\",\"12\"]",
       "endDate":"2026-12-31T00:00:00Z","orderPriceMinTickSize":0.001,"active":true,"closed":false,"acceptingOrders":true,"enableOrderBook":true},
      {"clobTokenIds":"[\"21\",\"22\"]","acceptingOrders":false,"enableOrderBook":true},
      {"clobTokenIds":"[\"31\",\"32\"]","acceptingOrders":true,"enableOrderBook":false},
      {"clobTokenIds":null,"acceptingOrders":true,"enableOrderBook":true},
      {"acceptingOrders":true,"enableOrderBook":true},
      {"clobTokenIds":"not json","acceptingOrders":true,"enableOrderBook":true},
      {"clobTokenIds":"[]","acceptingOrders":true,"enableOrderBook":true},
      {"id":10,"clobTokenIds":"[\"41\",\"42\"]","acceptingOrders":true,"enableOrderBook":true,"orderPriceMinTickSize":0.01}
    ]"#;

    #[test]
    fn extracts_tokens_from_tradable_markets_only() {
        let p = extract(PAGE).unwrap();
        let ids: Vec<&str> = p.tokens.iter().map(|(i, _)| i.as_str()).collect();
        assert_eq!(ids, vec!["11", "12", "41", "42"]);
        assert_eq!(p.usable_markets, 2);
    }

    #[test]
    fn labels_follow_the_token_not_just_the_market() {
        let p = extract(PAGE).unwrap();
        let (_, yes) = &p.tokens[0];
        let (_, no) = &p.tokens[1];
        assert_eq!((yes.outcome.as_deref(), no.outcome.as_deref()), (Some("Yes"), Some("No")));
        assert_eq!(yes.question.as_deref(), Some("Q1?"));
        assert_eq!(yes.condition_id.as_deref(), Some("0xc1"));
        assert_eq!(yes.tick_size.as_deref(), Some("0.001"));
        assert_eq!(yes.end_date.as_deref(), Some("2026-12-31T00:00:00Z"));
        assert_eq!((yes.active, yes.closed), (Some(true), Some(false)));
        // numeric id and missing labels are tolerated
        let (_, other) = &p.tokens[2];
        assert_eq!(other.market_id.as_deref(), Some("10"));
        assert_eq!((other.outcome.clone(), other.question.clone()), (None, None));
        assert_eq!(other.tick_size.as_deref(), Some("0.01"));
    }

    #[test]
    fn non_array_response_is_an_error() {
        assert!(extract(br#"{"error":"nope"}"#).is_err());
    }
}
