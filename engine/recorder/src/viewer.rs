//! `longshot-recorder book PATH --asset <token id or question text>`
//!
//! Replays the capture through the books and prints one market's book as of
//! the last frame in the capture.

use crate::bookreplay::{replay, NoObserver, RunEnd};
use longshot_book::fixed::{format_price, format_size};
use longshot_book::Side;
use longshot_common::meta::{RunMeta, TokenMeta};
use longshot_common::replay::Capture;
use longshot_common::timefmt::iso_utc;
use std::collections::BTreeMap;
use std::fmt::Write;

pub const GUIDE: &str = "\
How to read this
  * price   what ONE share costs, in dollars. A share pays $1 if the outcome happens and $0 if not,
            so a price of 0.083 means the crowd puts roughly an 8.3% chance on it.
  * size    how many shares are waiting at that price.
  * BIDS    people who want to BUY. The highest bid is at the top: it is the best price a seller can get now.
  * ASKS    people who want to SELL. The lowest ask is at the top: it is the best price a buyer can pay now.
  * spread  the gap between best ask and best bid. A trade happens when a buyer and a seller meet, so a
            wide spread means nobody agrees on the price yet. 'ticks' = how many price steps wide it is.
  * Yes and No are two separate books that mirror each other: Yes best bid is about 1 minus No best ask.
  * 'not ready' means we have no trustworthy snapshot (just reconnected, or the tick size changed), so we
            refuse to show levels rather than show stale ones.
";

fn with_commas(s: &str) -> String {
    let (int, frac) = s.split_once('.').map_or((s, None), |(i, f)| (i, Some(f)));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if let Some(f) = frac {
        out.push('.');
        out.push_str(f);
    }
    out
}

fn short(token: &str) -> String {
    if token.len() > 16 { format!("{}...{}", &token[..6], &token[token.len() - 6..]) } else { token.to_string() }
}

fn resolve(query: &str, metas: &[RunMeta], ends: &[RunEnd]) -> Result<Vec<(String, Option<TokenMeta>)>, String> {
    let mut labels: BTreeMap<&str, &TokenMeta> = BTreeMap::new();
    for m in metas {
        for (t, tm) in &m.tokens {
            labels.insert(t, tm);
        }
    }
    // A short number (`--asset 7`) means row 7 of the `markets` list.
    if !query.is_empty() && query.len() <= 6 && query.bytes().all(|b| b.is_ascii_digit()) {
        let n: usize = query.parse().map_err(|_| "bad number".to_string())?;
        let (end, meta) = latest_labelled(ends, metas).ok_or_else(|| NO_LABELLED.to_string())?;
        if n == 0 || n > end.set.len() {
            return Err(format!("there is no market #{n}: the latest labelled run lists #1 to #{}. Run `markets` to see them.", end.set.len()));
        }
        let token = end.set.name((n - 1) as u32).to_string();
        let label = meta.tokens.get(&token).cloned();
        return Ok(vec![(token, label)]);
    }
    if query.len() >= 10 && query.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(vec![(query.to_string(), labels.get(query).map(|m| (*m).clone()))]);
    }
    let q = query.to_lowercase();
    let mut hits: Vec<(String, TokenMeta)> = labels
        .iter()
        .filter(|(_, m)| {
            m.question.as_deref().is_some_and(|x| x.to_lowercase().contains(&q))
                || m.slug.as_deref().is_some_and(|x| x.to_lowercase().contains(&q))
        })
        .map(|(t, m)| (t.to_string(), (*m).clone()))
        .collect();
    if hits.is_empty() {
        return Err(format!("no market in the metadata files matches {query:?} (is there a polymarket_meta_*.json next to the capture?)"));
    }
    hits.sort_by(|a, b| (&a.1.question, &a.1.outcome).cmp(&(&b.1.question, &b.1.outcome)));
    let mut questions: Vec<&Option<String>> = hits.iter().map(|h| &h.1.question).collect();
    questions.dedup();
    if questions.len() > 3 {
        let mut msg = format!("{} markets match {query:?}; be more specific. First few:\n", questions.len());
        for q in questions.iter().take(8) {
            let _ = writeln!(msg, "  - {}", q.as_deref().unwrap_or("?"));
        }
        return Err(msg);
    }
    Ok(hits.into_iter().map(|(t, m)| (t, Some(m))).collect())
}

fn render_one(token: &str, label: Option<&TokenMeta>, ends: &[RunEnd], depth: usize) -> String {
    let mut o = String::new();
    let Some((end, id)) = ends.iter().rev().find_map(|e| e.set.id_of(token).map(|id| (e, id))) else {
        let _ = writeln!(o, "Token {}: not found in this capture (it was not subscribed in any run).", short(token));
        return o;
    };
    let book = end.set.book(id);
    let q = label.and_then(|l| l.question.as_deref()).unwrap_or("(no label: no metadata file for this run)");
    let _ = writeln!(o, "Market:   {q}");
    let _ = writeln!(o, "Outcome:  {}", label.and_then(|l| l.outcome.as_deref()).unwrap_or("?"));
    let _ = writeln!(o, "Token:    {}   Ends: {}", short(token), label.and_then(|l| l.end_date.as_deref()).unwrap_or("?"));
    let _ = writeln!(
        o,
        "As of:    {} (record #{} of run pid {}, connection {})",
        iso_utc(end.last_wall_ns),
        end.last_seq,
        end.run.pid,
        end.connection
    );
    let _ = writeln!(o, "Tick:     {} ({} price slots)   State: {}", format_price(book.tick()), book.slots(), if book.is_ready() { "ready" } else { "NOT READY - no trustworthy snapshot, no levels shown" });
    let bids: Vec<_> = book.levels(Side::Bid).take(depth).collect();
    let asks: Vec<_> = book.levels(Side::Ask).take(depth).collect();
    let _ = writeln!(o);
    let _ = writeln!(o, "  {:>9} {:>18}   |   {:>9} {:>18}", "BID price", "size", "ASK price", "size");
    for i in 0..depth {
        let l = bids.get(i).map_or((String::new(), String::new()), |l| (format_price(l.price), with_commas(&format_size(l.size))));
        let r = asks.get(i).map_or((String::new(), String::new()), |l| (format_price(l.price), with_commas(&format_size(l.size))));
        let _ = writeln!(o, "  {:>9} {:>18}   |   {:>9} {:>18}", l.0, l.1, r.0, r.1);
    }
    let (bb, ba) = (book.best_bid(), book.best_ask());
    let _ = writeln!(o);
    let _ = writeln!(o, "  Best bid: {}", bb.map_or("none".into(), |l| format_price(l.price)));
    let _ = writeln!(o, "  Best ask: {}", ba.map_or("none".into(), |l| format_price(l.price)));
    match (bb, ba) {
        (Some(b), Some(a)) if a.price >= b.price => {
            let _ = writeln!(o, "  Spread:   {} ({} ticks)", format_price(a.price - b.price), (a.price - b.price) / book.tick());
        }
        (Some(_), Some(_)) => {
            let _ = writeln!(o, "  Spread:   CROSSED book (best bid above best ask): something is wrong");
        }
        _ => {
            let _ = writeln!(o, "  Spread:   n/a (one side is empty)");
        }
    }
    let _ = writeln!(o, "  Levels:   {} bids, {} asks in total", book.level_count(Side::Bid), book.level_count(Side::Ask));
    o
}

const NO_LABELLED: &str = "no labelled run found: the scoreboard needs a recording made with the current recorder (it saves a polymarket_meta_*.json label file next to the capture). Record a fresh one: `record --data-dir ../data --duration-secs 60`.";

/// The most recent run that has a label file. Its subscribe order (volume rank) numbers the markets.
fn latest_labelled<'a>(ends: &'a [RunEnd], metas: &'a [RunMeta]) -> Option<(&'a RunEnd, &'a RunMeta)> {
    ends.iter().rev().find_map(|e| metas.iter().find(|m| m.run_id() == e.run).filter(|_| !e.set.is_empty()).map(|m| (e, m)))
}

fn clip(s: &str, n: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    if c.len() <= n { s.to_string() } else { format!("{}…", c[..n - 1].iter().collect::<String>()) }
}

pub const MARKETS_GUIDE: &str = "\
How to read this list
  * Each row is ONE side of a market: a market with outcomes Yes and No shows up as two rows.
  * #       the short number. Use it with `book`:  book ../data --asset 7
  * bid/ask the best price someone will pay / accept right now (a price of 0.62 = about a 62% chance).
  * spread  ask minus bid. Small = lots of agreement. '-' = one side of the book is empty.
  * state   ready = we trust this book. 'not ready' = no trustworthy snapshot (just reconnected, or an
            update we could not read), so we show nothing rather than something stale.
  * Yes and No rows of the same market mirror each other: Yes bid is about 1 minus No ask.
";

/// The scoreboard: every market of the latest labelled run, as of the last frame.
pub fn markets(cap: &Capture, metas: &[RunMeta]) -> Result<String, String> {
    let ends = replay(cap, &mut NoObserver);
    let (end, meta) = latest_labelled(&ends, metas).ok_or_else(|| NO_LABELLED.to_string())?;
    let mut o = String::new();
    let _ = writeln!(o, "Latest labelled run: pid {}, {} market sides, as of {}", end.run.pid, end.set.len(), iso_utc(end.last_wall_ns));
    let _ = writeln!(o);
    let _ = writeln!(o, "{:>4}  {:<48} {:<9} {:>8} {:>8} {:>8}  state", "#", "question", "outcome", "bid", "ask", "spread");
    let ready = end.set.ready_count();
    for id in 0..end.set.len() as u32 {
        let token = end.set.name(id);
        let label = meta.tokens.get(token);
        let b = end.set.book(id);
        let (bb, ba) = (b.best_bid(), b.best_ask());
        let f = |l: Option<longshot_book::book::Level>| l.map_or("-".to_string(), |l| format_price(l.price));
        let spread = match (bb, ba) {
            (Some(x), Some(y)) if y.price >= x.price => format_price(y.price - x.price),
            _ => "-".to_string(),
        };
        let _ = writeln!(
            o,
            "{:>4}  {:<48} {:<9} {:>8} {:>8} {:>8}  {}",
            id + 1,
            clip(label.and_then(|l| l.question.as_deref()).unwrap_or("(no label)"), 48),
            clip(label.and_then(|l| l.outcome.as_deref()).unwrap_or("?"), 9),
            f(bb),
            f(ba),
            spread,
            if b.is_ready() { "ready" } else { "not ready" }
        );
    }
    let _ = writeln!(o);
    let _ = writeln!(o, "{ready} of {} ready.", end.set.len());
    o.push('\n');
    o.push_str(MARKETS_GUIDE);
    Ok(o)
}

pub fn render(cap: &Capture, metas: &[RunMeta], query: &str, depth: usize) -> Result<String, String> {
    let ends = replay(cap, &mut NoObserver);
    let tokens = resolve(query, metas, &ends)?;
    let mut o = String::new();
    for (t, label) in &tokens {
        o.push_str(&render_one(t, label.as_ref(), &ends, depth));
        o.push('\n');
    }
    o.push_str(GUIDE);
    Ok(o)
}
