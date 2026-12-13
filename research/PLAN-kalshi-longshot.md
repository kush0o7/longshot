# Track 1 plan: is Kalshi's longshot overpriced? (planning only)

Status: **plan, not an analysis.** No account, no API key, no data downloaded. Written 2026-12-12 from Kalshi's
public documentation only. Anything I could not confirm from a docs page is marked **UNVERIFIED** and must be
checked (by hand, against the live API) before the rules in section 3 are frozen.

Nothing below has been run against data. The rules in section 3 are written *before* looking at any outcome so
they can be held to later ("pre-registered").

## 1. What data exists (from the public docs)

| Need | Where it lives | Notes |
|---|---|---|
| Markets: ticker, event, open/close times, result, settlement time | `GET /markets` (live), `GET /historical/markets` (archived) | Settled markets older than a moving cutoff are served only by the historical endpoints. [Historical Data](https://docs.kalshi.com/getting_started/historical_data) |
| Where the live/archive boundary is | `GET /historical/cutoff` returns `market_settled_ts`, `trades_created_ts`, `orders_updated_ts` | Each data type has its **own** cutoff; they move. So a full history needs live + historical endpoints stitched at each cutoff. [Cutoff](https://docs.kalshi.com/api-reference/historical/get-historical-cutoff-timestamps) |
| Price history while trading was open | Candlesticks: live `GET /series/{series_ticker}/markets/{ticker}/candlesticks`, archived `GET /historical/markets/{ticker}/candlesticks` | Intervals 1, 60 or 1440 minutes. Max 5,000 periods per request (longer ranges return 400, so split). Each candle carries **`yes_bid` and `yes_ask`** objects (open/low/high/close) *and* a `price` (trade) object, plus volume and open interest. Field names differ between the live endpoint (`_dollars`, `_fp` suffixes) and the historical one (plain `volume`, `open_interest`). [Market candlesticks](https://docs.kalshi.com/api-reference/market/get-market-candlesticks), [Historical candlesticks](https://docs.kalshi.com/api-reference/historical/get-historical-market-candlesticks) |
| Many tickers at once | `GET /markets/candlesticks` (batch) | Up to 100 tickers per request, at most 10,000 periods in total. [Batch](https://docs.kalshi.com/api-reference/market/batch-get-market-candlesticks) |
| Individual trades | `GET /historical/trades` for trades older than `trades_created_ts` | Useful for volume checks; **not** used for the price definition (section 3.1). [Historical Data](https://docs.kalshi.com/getting_started/historical_data) |
| Order-book history (full depth over time) | Only the *current* book is documented (`GET /markets/{ticker}/orderbook`). No historical order-book endpoint found. | **UNVERIFIED** that none exists. Assume none: this is why bid/ask candles are the price source. |

**How far back does it go?** The docs describe a *moving cutoff*, not a start date. I found no page stating the
earliest available date for markets, candles or trades. **UNVERIFIED** (Kalshi began trading in 2021, but that is
my background knowledge, not a doc citation). First action once we have access: read `/historical/cutoff` and
the earliest `close_time` returned by `/historical/markets`.

**Does it need authentication?** Partly settled by the docs: the quick start fetches open markets from
`GET /markets` with no auth, and the order-book endpoint is stated to need none
([Making your first request](https://docs.kalshi.com/getting_started/making_your_first_request)). The WebSocket
needs an authenticated handshake even for public channels
([WebSockets quick start](https://docs.kalshi.com/getting_started/quick_start_websockets)).
**UNVERIFIED:** whether the `/historical/*` endpoints and candlesticks are also open without a key. Plan for
"REST market data is public" but confirm with one unauthenticated request per endpoint before relying on it.
Nothing in this plan needs an account or key unless that check fails.

**Rate limits.** Token buckets per tier; most requests cost 10 tokens. Read budget: Basic 200 tokens/s (about 20
default requests/s), Advanced 300, higher tiers up to 12,000. Basic/Advanced buckets hold ~3 s of burst. Over the
limit returns HTTP 429 with no `Retry-After`, so use exponential backoff. Public endpoints charge the caller's IP
budget. [Rate limits](https://docs.kalshi.com/getting_started/rate_limits). Rough sizing at Basic: 100k markets
x 1 candle request each, batched 100 tickers per call, is on the order of 1,000 calls, i.e. minutes, not hours.
(Estimate only; per-endpoint token costs **UNVERIFIED**.)

## 2. Fees (needed before any "edge" claim)

Taker fee (Kalshi fee schedule effective 7 July 2026, [PDF](https://kalshi.com/docs/kalshi-fee-schedule.pdf),
[page](https://kalshi.com/fee-schedule)):

    fee = round_up( M x 0.07 x C x P x (1 - P) )      C = contracts, P = price in dollars, M = multiplier (default 1)

Maker fee uses 0.0175 instead of 0.07. The PDF says rounding is up to the centicent (fee + position cost); the API
docs say the trade fee is rounded up to $0.000001 and a separate rounding-fee adjustment follows
([Fee rounding](https://docs.kalshi.com/getting_started/fee_rounding)). **The two descriptions differ; UNVERIFIED
which governs.** Some series (e.g. S&P and Nasdaq markets) have different fee treatment, and **the schedule has
changed over time**, so a fee table *by date* is required for a multi-year backtest (UNVERIFIED: history of past
schedules; the July 2026 PDF is the only one I saw). Not found: any settlement fee (UNVERIFIED that there is none).

Why this matters for longshots: the fee is proportional to P(1-P), so at P = 0.05 it is 0.07 x 0.05 x 0.95 =
**0.33 cents per contract** (before rounding up to the next cent/centicent). Against a mispricing that might be
1 cent or less, rounding rules matter. Hence fee handling is frozen in section 3.4 rather than decided later.

## 3. Pre-registered rules (draft: freeze after the UNVERIFIED items are checked)

### 3.1 Price definition: what price counts as "the market's belief"
- Source: **bid/ask candles**, never last trade. Last trades go stale in thin longshot markets and mix in
  old information.
- Snapshot time `t*` = **24 hours before the market's scheduled close time** (`close_time`), using the 60-minute
  candle that *ends* at or before `t*`. Only information available at `t*` is used.
- Quote used: `yes_ask.close` (what a buyer of YES would have paid) and `yes_bid.close`. Implied probability for
  calibration is the **midpoint** `(bid + ask)/2`; the tradable price for profit calculations is the ask (buy
  YES) or `1 - bid` (buy NO).
- A market is **eligible** only if, at `t*`: it is open and has both a bid and an ask; the spread is at most 3
  cents; it opened at least 24 h before `close_time` (so `t*` exists); and it has not been voided or settled at a
  scalar value. Markets failing these are **excluded and counted** (report the counts by reason).
- Never use any candle ending after `t*`, any settlement field, or `result` to choose which markets to include.
- Caveat to resolve (UNVERIFIED): some markets close early once the outcome is known. `close_time` (scheduled) is
  used for `t*`, so an early-closing market whose outcome was already public at `t*` would look like a free
  win/loss. Mitigation: record `actual_close_ts - scheduled_close_ts`, report results with and without markets
  that closed before `t*`.

### 3.2 Buckets
Fixed before looking: YES **midpoint** price in cents, **[1-2], [3-5], [6-10]** are the pre-registered longshot
buckets (primary). **[11-20], [21-50], [51-80], [81-99]** are reported as context only and are *not* part of the
test. The three primary buckets are three tests, so the significance threshold is Bonferroni-corrected (section 3.5).

### 3.3 Outcome and per-contract return
- Outcome `y` = 1 if the market resolved YES, else 0 (voided markets excluded and counted).
- Primary strategy under test: **buy NO**, i.e. fade the longshot, at `1 - yes_bid`, held to settlement.
  Net profit per contract = `(1 - y) - (1 - bid) - fee_NO` where `fee_NO` comes from section 3.4 at NO price
  `1 - bid`. (The mirror test, buy YES at the ask, is reported as a sanity check: if longshots are overpriced it
  should lose money.)
- Also report the **calibration gap**: realised YES frequency minus mean implied midpoint, with Wilson 95% CIs.

### 3.4 Fee handling (frozen)
- Taker fee formula from section 2, evaluated **per 100-contract order** and divided by 100, to avoid the artefact
  of rounding a single contract up to a whole cent. Rounding rule: **round up to the next cent** (conservative:
  it can only make fees larger; if the centicent rule governs, results can only improve, so any "no edge" verdict
  is robust to this ambiguity). Report both gross and net-of-fee.
- Fee table **by date** (schedules change). If a date's schedule cannot be found, use the highest known
  coefficient (conservative) and flag those rows.
- Maker fees (0.0175) are reported as a secondary scenario only. A resting order may not fill, and longshot
  sellers are plausibly adversely selected, so the primary case assumes taker fills.
- No modelling of price impact, queueing or capacity in this phase. Anything that survives goes to a separate
  execution study.

### 3.5 Train / test split and inference
- Split by `close_time`, never randomly. **Train / exploration: markets with `close_time` up to 2025-12-31.**
  **Hold-out test: `close_time` from 2026-01-01 to the latest settled market available at the first pull.**
  (Dates UNVERIFIED against actual data volume: adjust *once*, before looking at test-period outcomes, if the
  hold-out has fewer than 300 eligible markets in any primary bucket.)
- Train data may be used for debugging and for sanity-checking the pipeline. **The hold-out is evaluated exactly
  once**, after the code and every rule here are frozen (git tag). No parameter changes after that.
- Markets from the same event are correlated (many strikes on one outcome), so uncertainty uses a **cluster
  bootstrap by `event_ticker`** (at least 10,000 resamples), not market-level standard errors.
- Primary test statistic: mean net profit per contract of the buy-NO strategy in each primary bucket in the
  hold-out. One-sided test, H0: mean <= 0. Significance level 0.05 / 3 (Bonferroni over the three buckets).

### 3.6 What counts as "no edge" (decided in advance)
Declare **no edge** unless, in the hold-out, for at least one primary bucket **all** of these hold:
1. net-of-fee mean profit per contract is **> 0.5 cent**, (smaller than this would not survive execution costs
   we have not modelled);
2. the lower end of the cluster-bootstrap one-sided interval at the corrected level is **> 0**;
3. the sign of the effect matches the train period (a train-period effect that vanishes or reverses is not
   confirmation);
4. the result is not driven by a single event or series (dropping the largest-contribution event cluster keeps it
   positive).

If gross (before-fee) mispricing exists but net does not, the honest write-up is "longshot bias exists but fees
absorb it", which is a result, not a failure. Report all of: calibration gaps, gross, net, sample sizes, exclusion
counts, and the train/test comparison, whichever way the verdict falls.

## 4. Checks to do first (all read-only, no key unless noted)
1. One unauthenticated request each to `/historical/cutoff`, `/historical/markets`,
   `/historical/markets/{ticker}/candlesticks` and `/markets/candlesticks`: confirm auth needs, field names, the
   earliest `close_time`, and per-request token cost.
2. Confirm whether any historical order-book endpoint exists.
3. Find the fee schedule history (earlier PDFs) and decide which rounding rule governs.
4. Count eligible markets per bucket and period under section 3.1 *using market metadata only* (no outcomes) to
   confirm the split gives enough hold-out markets.
5. Freeze section 3 in git (tag) before any outcome field is read.

## 5. Sources (public docs, read 2026-12-12)
- Historical data overview: https://docs.kalshi.com/getting_started/historical_data
- Historical cutoff: https://docs.kalshi.com/api-reference/historical/get-historical-cutoff-timestamps
- Market candlesticks: https://docs.kalshi.com/api-reference/market/get-market-candlesticks
- Historical market candlesticks: https://docs.kalshi.com/api-reference/historical/get-historical-market-candlesticks
- Batch candlesticks: https://docs.kalshi.com/api-reference/market/batch-get-market-candlesticks
- Rate limits and tiers: https://docs.kalshi.com/getting_started/rate_limits
- Making your first request: https://docs.kalshi.com/getting_started/making_your_first_request
- WebSockets quick start: https://docs.kalshi.com/getting_started/quick_start_websockets
- Fee schedule (PDF, July 2026): https://kalshi.com/docs/kalshi-fee-schedule.pdf
- Fee schedule page: https://kalshi.com/fee-schedule
- Fee rounding (API): https://docs.kalshi.com/getting_started/fee_rounding

Note on provenance: these facts come from search-result summaries of the pages above, not from reading each page
in full. Treat every number as "to be confirmed against the page" until step 4.1 is done.
