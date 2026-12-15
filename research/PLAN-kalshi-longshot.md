# Track 1 plan: is Kalshi's longshot overpriced?

Status: **facts checked (Level 4), prior work reviewed, section 4 FROZEN 2026-12-14 17:01:01 America/Phoenix.** No account, no API key, no login. No
analysis has been run and no win rate has been computed by price. Written 2026-12-12; checked 2026-12-14
(dates are America/Phoenix). All timestamps are stored in UTC.

Labels: **CONFIRMED** = the old claim holds, with proof. **CORRECTED** = old claim, then the new fact.
**NOT SETTLED** = could not be proven; the text says what is assumed instead.

Proof: request numbers (`#n`) refer to `data/kalshi_samples/requests.log` (local, gitignored). `B` means
`https://external-api.kalshi.com/trade-api/v2`.

## 0. Prior work

"Opened" says what was actually read. **UNVERIFIED** = seen only in a search snippet. Where a cell says "none
found", the text was searched and nothing turned up; it is not proof of absence.

### Kalshi

| Source (opened) | Data and period | How the price was chosen | Fees | Sample and uncertainty | Finding | Weaknesses or traps |
|---|---|---|---|---|---|---|
| [Bürgi, Deng & Whelan](https://www.karlwhelan.com/Papers/Kalshi.pdf), Jan 2026 (author's copy, main results) | Trades, 2021 to April 2025 | **Last trade**: at close, then at 24 h steps back up to 10 days | Taker fee, 100 contracts rounded up | 46,282 contracts, 12,403 events, 313,972 prices counting both sides; clustered by event and contract | Contracts under 10c lose over 60%; takers average -31%, makers -10% | Horizons hang off the actual close; keeps only markets with at least $1,000 **final** volume and final spread of 20c or less (both known only later); last trades, not quotes |
| [Shah, code repo](https://github.com/todarshs-1/kalshi-favorite-longshot-bias) (README and pre-game script) | MLB, 2025-26 | **Last trade** at least 30 min before the start time in the ticker, 48 h lookback | None in that script | One row per game, z-test | README: the first analysis used last trades, after winners were known, and "created a fake bias" | Still trades, not quotes; one sport |
| Shah, [SSRN 7658058](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=7658058): **UNVERIFIED** (bot check) | 26,192 sports and weather markets | Pre-outcome re-test | ? | 810 MLB games | Gap of about 2 points, p = 0.24: not distinguishable from chance | Snippet only |
| Krause, [unemployment](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=7110758), [CPI](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=7087538), [macro](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=7119120): **UNVERIFIED** (bot check) | 2021 to March 2026 | ? | ? | 287, 95 and 2,668 contracts | Bias in unemployment; none in CPI or Fed | Snippets only; small samples |
| [PDiTO/pm-calibration](https://github.com/PDiTO/pm-calibration) (write-up, Kalshi loader) | Kalshi and Polymarket, Jan-Sep 2026 | Bid/ask mid at **scheduled** time minus h; tight-spread test on a log-odds scale; staleness limit | Returns at mid and bid, before fees | 10,477 Kalshi contracts; cluster bootstrap, related events merged | Kalshi slope 1.06 [1.01, 1.11]: small bias below 20c, not significant at their 99.5% level | One nine-month window |
| [jrwana/market-calibration](https://github.com/jrwana/market-calibration) (README, data notes) | Kalshi and Polymarket, Nov 2024 to Nov 2026 | Mid if spread of 10c or less, else last trade, 30, 7 and 1 days before scheduled close | Not modelled | 5,241 markets, 2,419 events (both venues); event bootstrap | Kalshi under 10c resolved YES 2.3 points less often than priced [-2.9, -1.6] | Last-trade fallback; at most 3 markets per event |
| [hrishi-tailor](https://github.com/hrishi-tailor/prediction-market-calibration) (README) | Both venues, 2021-26 | Mid (spread of 10c or less), 30 d to 1 h before close | Taker fee at the ask | 16,533 Kalshi markets; event clustering, multiple-test correction | Slope 1.11 one day out. **Fading longshots loses 0-2%**; no price bucket earns significantly | Anchored on actual close; needs 1,000 contracts lifetime volume |
| [nalimmm](https://github.com/nalimmm/kalshi-calibration) (README) | Kalshi, fixed-date series only | Mid, or last trade when wide, 1 h to 30 d before close | In the exploitability test | 12,970 prices, 1,979 events; event bootstrap | Calibrated one day out (1.07 [0.98, 1.18]); tail bias near close; nothing exploitable for a taker | Anchored on actual close |
| [Moshrefi, arXiv 2607.14430](https://arxiv.org/pdf/2607.14430) (abstract, method) | 23M Kalshi sports moneyline trades | Every trade, grouped by time to settlement | Excluded | No clustering or intervals found | Calibration changes sharply near the end | Time to settlement is only known afterwards |

### Polymarket, Intrade, racetracks

| Source (opened) | Data and period | Price | Fees | Sample and uncertainty | Finding | Weaknesses or traps |
|---|---|---|---|---|---|---|
| [Cardozo & Rivero-Wildemauwe, arXiv 2609.12878](https://arxiv.org/pdf/2609.12878) (intro, results) | Polymarket, Nov 2022 to Mar 2026, 588M trades | All trade prices | Not in returns | Clustered by parent event | Under 10c: **-6.3% per market, but +4.1% when each event weighs equally** | Weighting can flip the sign; trade prices at any time |
| [Qiu, arXiv 2610.13593](https://arxiv.org/pdf/2610.13593) | Polymarket weather, Dec 2025 to Jul 2026 | Mean taker trade price near h before the daily peak | Yes | 2,189 events; event bootstrap, time split | Longshots mildly dear 30-48 h out; favourites worse near the end | Trades, not quotes; short preprint by a school student |
| [Page & Clemen 2013](https://people.duke.edu/~clemen/bio/Published%20Papers/45.PredictionMarkets-Page&Clemen-EJ-2013.pdf) (model, method) | Intrade, 1,787 markets, 500,000+ transactions | Transaction prices by time to expiry | Discounting | Clustered bootstrap | Calibrated near expiry, biased far out (money tied up) | Old venue, last-trade style prices |
| [Snowberg & Wolfers](https://eriksnowberg.com/papers/Snowberg-Wolfers%20Risk%20Love%20or%20Decision%20Weights-NBER.pdf) (abstract, data) | US horse racing 1992-2001, 6.4M starts | Final pool odds | Track take | Very large sample | Longshots overbet; misperception explains it better than risk-love | Different market design |

Kaggle: one search of kaggle.com found no notebook testing this on resolved Kalshi markets.

### a) What is already known
- Cheap Kalshi contracts have tended to win less often than their price says. The size depends heavily on **how
  and when** the price is taken: large with last trades near the end, small with live quotes at a fixed time.
- With careful timing, several studies find the leftover bias too small to profit from after spread and fees.
- So the likely result of this study is "no edge" or "inconclusive". That is the honest starting expectation.

### b) Their traps: which we avoid, which we do not
| Trap | Us |
|---|---|
| Last trade as the price | Avoided (rule 4) |
| Snapshot hung on the actual close | Avoided only in part: see P1 |
| Filtering on lifetime volume or final spread | Avoided (rule 5 uses only `t*`) |
| Dropping early closers by outcome | Avoided (rule 2) |
| Treating strikes of one event as independent | Avoided (rule 11) |
| Related events moving together (same day, same game) | **Not avoided**: P3 |
| Weighting by market can disagree with weighting by event | **Not avoided**: P4 |
| A 3c spread is wide for a 2c contract | **Not avoided**: P5 |
| Testing on a period others already published | **Not avoided**: 2026 has been studied and we have read the results: P6 |
| Sample swamped by hourly markets that can never have a `t*` | **Not avoided**: P2 |

### c) What this study adds
Modest, and it should be described that way. Fixed-time quotes, event clustering and fee-aware returns have all
been done. What none of the opened sources showed together: rules frozen under a public git tag with a
deviations log; one narrow tradable test (buy NO at the bid, after the fee) on the longshot buckets; a third
verdict that separates "ruled out" from "too little data"; and (with P6) a test on markets that had not yet
closed when the rules were written. It is a stricter replication, not a discovery.

### d) Rule changes from this review
P1 to P7 and F1 were approved by Kush on 2026-12-14 and are part of section 4.

## 1. What data exists

| Need | Where it lives | Notes |
|---|---|---|
| Markets: ticker, event, open/close times, result, settlement time | `GET /markets` (live), `GET /historical/markets` (archived) | Stitch the two at the cutoff. |
| Live/archive boundary | `GET /historical/cutoff` | On 2026-12-14: markets and trades cutoff `2026-10-15T00:00:00Z`; it moves. #2 |
| Price history | live `GET /series/{series}/markets/{ticker}/candlesticks`, archived `GET /historical/markets/{ticker}/candlesticks` | 1, 60 or 1440 minute candles, max 5,000 periods. |
| Many tickers at once | `GET /markets/candlesticks` | Live tier only; 100 tickers, 10,000 periods. |
| Trades | `GET /markets/trades`, `GET /historical/trades` | Not used for the price definition. |

### 1.1 How far back: CONFIRMED to Kalshi's first weeks
Old: UNVERIFIED. Paged each series to the end of `B/historical/markets?series_ticker=…`:

| Series | Markets | Earliest market | Opened | Settled | Hourly candles | Trades (oldest) |
|---|---|---|---|---|---|---|
| KXCPI | 522 | `CPI-21JUN-T0.6` | 2021-06-30 | 2021-07-15, yes | 46 | 92 (2021-07-01) |
| KXFED | 413 | `FED-21JUL-T0.25` | 2021-07-02 | 2021-07-30, no | 69 | 61 (2021-07-02) |
| KXPAYROLLS | 396 | `PROLLS-23MAR-T500000` | 2023-03-10 | 2023-04-07, no | 23 | 6 (2023-03-10) |

- Request by the new series name (`KXCPI`): old tickers are filed there, and `series_ticker=CPI` returns nothing.
- **Candles are sparse.** A candle exists only when something happens (gaps of up to 237 h in these three
  markets). The quote carries forward: the next candle's bid and ask `open` equalled the previous `close` in
  135 of 135 adjacent pairs.

### 1.2 Access without a key: CONFIRMED
Old: UNVERIFIED. HTTP 200 with no credentials on `/historical/cutoff` (#2), `/historical/markets` (#5),
`/historical/markets/{ticker}/candlesticks`, `/historical/trades`, live candlesticks (#97), batch candlesticks
(#98) and `/series` endpoints (#94). Account endpoints need auth: `B/historical/fills?limit=1` returned
**401** `token_authentication_failure` (#93).

Excerpts:

    historical candle: {"end_period_ts":1625763600,"volume":"95.00","yes_bid":{"close":"0.3100",…},"yes_ask":{"close":"0.3200",…}}
    live candle (#97): {"end_period_ts":1793232000,"volume_fp":"707211.77","yes_bid":{"close_dollars":"0.4300",…},"yes_ask":{"close_dollars":"0.4400",…}}

**The field names differ between the two tiers** (`close` vs `close_dollars`, `volume` vs `volume_fp`). The parser
must handle both and fail loudly on neither.

### 1.3 Order-book history: CONFIRMED none
Old: UNVERIFIED. The [OpenAPI spec](https://docs.kalshi.com/openapi.yaml) (#1) lists no historical order-book
endpoint; only the current `/markets/{ticker}/orderbook` and `/markets/orderbooks`. For a settled market the
latter returns empty arrays (#96).

Bid/ask candles exist with `yes_bid` and `yes_ask`, each with `open`, `low`, `high`, `close`, plus a `price`
(trade) object that is null when nothing traded, volume and open interest. An empty side shows as bid `0.0000`
or ask `1.0000`. There is **no depth**: candles do not say how many contracts were on offer at the best price.

### 1.4 Rate limits: CONFIRMED (docs give no unauthenticated number)
- [Docs](https://docs.kalshi.com/getting_started/rate_limits): "Unauthenticated public requests are subject to
  separate limits." Basic authenticated read budget is 200 tokens/s, default cost 10. 429 has no `Retry-After`.
- Headers seen without a key: `X-Ratelimit-Limit: 600`; `X-Ratelimit-Cost: 50` for one candlestick call (live or
  batch), 10 for order books. `Reset: 0.25` after a 50-token call implies a refill of 200 tokens/s, so about
  4 candle calls/s (inferred). Publicly cached responses carry no rate headers.
- CORRECTED. Old: "batched 100 per call, ~1,000 calls, minutes". Batch serves only the live tier. Archived
  markets need **one candle request each**, so requests are the bottleneck (section 6).

## 2. Fees

### 2.1 Which rounding governs: CONFIRMED, the two descriptions are two layers
Old: "the PDF says centicent, the API docs say $0.000001; UNVERIFIED which governs."
[Fee rounding](https://docs.kalshi.com/getting_started/fee_rounding): the trade fee is rounded up to $0.000001,
**then** a rounding fee aligns the balance: to **$0.0001 (a centicent) for direct members**, to $0.01 for members
of an intermediary (FCM). For an account opened on Kalshi itself the net effect is round-up-to-centicent.

Worked example, taker, M = 1, `0.07 x C x P x (1-P)`:

| Price | Raw, 1 contract | Direct member today | Cent rounding (2022 rule, FCM) | Raw, 100 contracts | Direct, 100 | Cent, 100 |
|---|---|---|---|---|---|---|
| 0.05 | 0.003325 | $0.0034 | $0.01 | 0.3325 | $0.3325 | $0.34 |
| 0.50 | 0.0175 | $0.0175 | $0.02 | 1.75 | $1.75 | $1.75 |
| 0.95 | 0.003325 | $0.0034 | $0.01 | 0.3325 | $0.3325 | $0.34 |

A single contract at 5c costs three times more under cent rounding, so order size is part of the rule.

### 2.2 Fee history by date: CORRECTED, partly available
Old: "only the July 2026 PDF".

| Evidence | Says |
|---|---|
| [CFTC filing, fee schedule dated 2022-09-22](https://www.cftc.gov/sites/default/files/filings/orgrules/22/09/rule091222kexdcm003.pdf) (#27) | `round up(0.07 x C x P x (1-P))` to the next cent; S&P 500 and Nasdaq-100 use 0.035; "There is no settlement fee." |
| Schedule effective 2026-07-07 ([PDF](https://kalshi.com/docs/kalshi-fee-schedule.pdf), search summary only) | `M x 0.07`, maker 0.0175 with default M = 0, centicent |
| `B/series/fee_changes?show_historical=true` (#4) | 125 per-series changes, **earliest 2025-10-04**; multipliers seen: 1, 0.5, 0 |

**What this means for a multi-year backtest:** there is no complete, machine-readable fee history. The general
coefficient is 0.07 at both dated points; what happened between Sept 2022 and Oct 2025, and before Sept 2022, is
**NOT SETTLED**. Net profit is therefore computed under an *assumed* fee (0.07, cent rounding), and reported with
the gross figure and the break-even coefficient so a reader can apply their own.

The July 2026 PDF could not be opened: kalshi.com answered our script with a bot-protection page (HTTP 429, #26).
We did not try to get round it.

### 2.3 Settlement fee: CONFIRMED none, from 2026-07-07
PDF checked by hand by Kush on 2026-12-14 ("Last updated and effective: July 7, 2026"): "There is no settlement
fee." The 2022 filing says the same for its date. Dates between are **assumed** none. (Rule 3.13(c) still lets
Kalshi add one later.)

### 2.4 The July 2026 PDF (checked by hand by Kush, 2026-12-14)
- Taker: `round up(M x 0.07 x C x P x (1-P))`.
- **Internal inconsistency:** the text says it rounds "to a centicent", but the PDF's own table rounds to the
  whole cent (100 contracts at $0.05: $0.34; 1 contract: $0.01). Rule 8 keeps cent rounding on 100 contracts: it
  matches the table and is never cheaper than the centicent reading.
- Maker: 0.0175 with default M = 0, so maker fees apply only on listed series. Secondary scenario only.
- A "Non-Standard Fees" table gives per-series multipliers. Taker multiplier 0 (no fee) includes KXGREENLAND,
  KXIRANDEMOCRACY, KXPAHLAVIHEAD, KXELECTIRAN, KXCITRINI, KXDOED, KXGAMBLINGREPEAL, KXLAYOFFSYINFO, KXBTCY and
  KXETHY (examples, not the full list). KXMVE combos have maker multiplier 2 (combos are excluded here). The
  table used by this study is in 4.1.

## 3. Early close

### 3.1 CORRECTED: `close_time` is not the scheduled close once a market has settled
Old: "`close_time` (scheduled) is used for `t*`".

- Open NFL markets (#38): `close_time` = `latest_expiration_time`, about 2 days after the game.
- Settled NFL markets: `close_time` = the moment the game ended (e.g. `03:48:50Z`, last trade `03:48:50.6Z`),
  44 to 48 h before `latest_expiration_time`. The original value was overwritten.
- [Market lifecycle](https://docs.kalshi.com/getting_started/market_lifecycle): `close_time` "may be moved earlier".

### 3.2 Sample of 50 settled markets (`early_close_sample.json`)

| Group | n | Closed ahead of the listed schedule? | Last trade | Settled after close |
|---|---|---|---|---|
| NFL, MLB games | 20 | **20**, when a winner was declared (44 to 72 h before the latest expiration) | within 60 s of close | 2 to 6 min |
| "Next Pope before 2035" | 2 | **2**, closed 2026-03-31, result no | about 18 h before close | 30 min |
| NYC high temperature | 10 | 0 (clock close, 11:59 pm local) | 0 to 8 h before close | 6 to 8 h |
| CPI, Fed, payrolls | 15 | 0 (clock close around the release; inferred from round times) | 0 to 141 h before close | 0.4 to 1.7 h |
| Government shutdown | 3 | 0 | at close | 1 to 2 h |

**22 of 50 closed early.** `can_close_early` is true on nearly all of them, including the weather markets that
never do, so **the flag is useless**; `early_close_condition` (text) is what distinguishes the cases. Trades are
stamped up to 59 s *after* `close_time`, so `close_time` is not an exact halt. No field records when the result
became publicly known; `settlement_ts` is an upper bound.

### 3.3 Why this can fake an edge
If a "will X happen before 2035" market closes the day X happens, then `close_time - 24h` is a time chosen
*because of the outcome*. Dropping markets that closed early is no better: it removes mostly YES results and
would flatter a buy-NO strategy. The exclusion has to use something known when the market was listed. The proposed
rule is 4.2 and 4.3 below.

### 3.4 Time fields: which are written after the event (found during the prior-work review)
- `occurrence_datetime` is **often filled in afterwards.** PDiTO's loader never uses it for that reason. Our 50
  markets agree: MLB `26OCT27` shows 04:07:14Z against a scheduled 03:00:00Z; NFL `26OCT12BUFLAR` 03:44:50Z
  against 03:15:00Z; CPI and payrolls carry to-the-second times after the release. The
  [OpenAPI spec](https://docs.kalshi.com/openapi.yaml) calls it the "recorded datetime when the underlying event
  occurred".
- `expected_expiration_time` stayed on scheduled-looking times in every sports, weather, data and Fed event of our sample. PDiTO warns it
  often equals `latest_expiration_time` (a deadline plus buffer) and, on 2021-22 markets, `open_time`.
- `close_time` for NYC weather follows **standard time**: 2026-10-14 05:00Z is 01:00 EDT (22:00 Phoenix), while
  December's 04:59Z is 23:59 EST. Do not rebuild a cutoff from "New York midnight"; use the timestamp and test it.

## 4. Pre-registered rules: FROZEN 2026-12-14 17:01:01 America/Phoenix

Freeze time (UTC): `2026-12-15T00:01:01Z`

Nothing in section 4 is edited from here on. A change goes in the dated **Deviations** section (section 9) with its
reason. Git tag: `prereg-v1`. No outcome had been collected or analysed for this study when it was frozen.
**[NEW]** marks what was added in the last revisions before the freeze; all of it is approved.

### 4.0 Definitions (apply to both rounds)
1. **Universe.** Binary markets, excluding multivariate combos. Voided and scalar results are counted and dropped.
2. **Event-triggered markets are out,** judged from `early_close_condition` text, never from when a market
   closed. "Expire early" (any wording) = triggered. "After a winner is declared", "after the
   half ends", "after the match result", "game is declared final" = scheduled. Any other string is classified by
   hand before outcomes are read, and the mapping is committed.
3. **Scheduled time A** (P1, corrected). Never use `can_close_early` or `occurrence_datetime`.
   (a) `close_time`, only where it is fixed in advance: the condition text says the last trading time holds
   regardless of events, or the series starts with `KXHIGH` **and** has category Climate and Weather (NYC and other daily highs; 61 of the 65
   `KXHIGH*` series on the freeze date);
   else (b) `expected_expiration_time` if after `open_time` and before `latest_expiration_time`;
   else (c) `close_time` as fallback, counted, results shown with and without (3.4% of the pilot).
4. **Snapshot** `t*` = A - h. **Price:** the last 60-minute candle ending at or before `t*`. Eligible if: open at
   `t*`, bid > 0, ask < 1, spread at most 3c, and a fresh enough candle:
   - 24 h variants (and the A - 48 h robustness run): the candle is at most 72 h old.
   - **[NEW]** 6 h and 1 h variants (#2, 3, 12 to 17, 20): the candle ends **no more than 2 h before `t*`**.
     Candles appear only when something changes, so this also filters for recently active markets.
5. **[NEW] Narrow windows.** Request only `[A - 120 h, A - 1 h]` (covers every `h` from 1 to 48). Tested: same
   quote as the full history on 6 of 6 cases (section 6).
6. **Long shot (LS):** YES midpoint under 10.5c; buy NO at `1 - yes_bid`, hold to settlement. **Favourite (FAV):**
   YES midpoint over 89.5c; buy YES at `yes_ask`.
7. **Fees.** `0.07 x 100 x P x (1-P)` rounded up to the cent, divided by 100, for every date and series; no
   settlement fee. F1: a secondary table with July 2026 per-series multipliers (UNVERIFIED for earlier dates).
   Maker is not in this study.
8. **Sample** (P2). Whole events, fixed committed seed, chosen from metadata alone, only markets with
   `open_time <= A - 24 h`. The same sample serves every variant. Sizes: up to **80,000** train
   markets; 40,000 for the 2026 secondary period.

### 4.1 [NEW] Round 1: exploration (train only, A up to 2025-12-31)
- A menu of **20 variants**, below. Nothing outside it is run.
- **Every run is logged** in `research/TRYOUT_LOG.md`: number, name, exact rule, code commit, train result.
  Failures and ineligible variants included. Robustness and diagnostic runs are logged too, marked
  "not selectable"; they are run only for the baseline and the selected variant.

| # | Family | Rule | h | Scope |
|---|---|---|---|---|
| 1 | baseline | LS | 24 | all |
| 2 | A near expiry | LS | 6 | all |
| 3 | A | LS | 1 | all |
| 4 | B category | LS | 24 | sports |
| 5 | B | LS | 24 | economics |
| 6 | B | LS | 24 | weather |
| 7 | B | LS | 24 | other |
| 8 | C zero fee | LS, fee 0 (UNVERIFIED before July 2026) | 24 | the 14 zero-fee series below |
| 9 | D both sides | LS + FAV, one portfolio | 24 | all |
| 10 | E overround | basket (below) | 24 | mutually exclusive events |
| 11 | E | LS legs only, in events whose YES bids sum over $1 | 24 | mutually exclusive events |
| 12 | A+B | LS | 6 | sports |
| 13 | A+B | LS | 1 | sports |
| 14 | A+B | LS | 6 | economics |
| 15 | A+B | LS | 6 | weather |
| 16 | A+D | LS + FAV | 6 | all |
| 17 | A+D | LS + FAV | 1 | all |
| 18 | B+D | LS + FAV | 24 | sports |
| 19 | B+D | LS + FAV | 24 | economics |
| 20 | A+E | basket | 6 | mutually exclusive events |

- **Categories** come from the series `category` (equal to the event's on 195 of 195 pilot events): sports = Sports; economics = Economics, Financials,
  Companies; weather = Climate and Weather; other = the rest.
- **h = 1 is not pre-event for games:** A is about three hours after the start, so it is in-play trading. h = 6 is
  about three hours before the start.
- **Mutual exclusivity** is taken from the event field `mutually_exclusive` = true ("at most one market in this
  event can resolve to yes", [OpenAPI](https://docs.kalshi.com/openapi.yaml)), never inferred from titles. In
  round 1 it is audited on train: any flagged event with two YES results is reported and family E dropped.
- **Basket:** legs with a fresh quote, spread <= 3c and bid above that leg's fee. If the sum over legs of
  (bid - fee) exceeds $1, buy NO on every such leg. At most one YES means the basket pays at least (legs - 1).
  Candles carry **no depth and no proof both legs could fill**, so this is a paper arbitrage.
- **[NEW] Fee table for variant 8 and F1:** taker multiplier 0 for these 14 series, **as of the freeze date;
  UNVERIFIED for earlier dates.** Every series not in the table uses multiplier 1.

  | Series | Source |
  |---|---|
  | `KXBTCY` | July 7, 2026 fee PDF, transcribed by Kush |
  | `KXCITRINI` | July 7, 2026 fee PDF, transcribed by Kush |
  | `KXDOED` | July 7, 2026 fee PDF, transcribed by Kush |
  | `KXELECTIRAN` | July 7, 2026 fee PDF, transcribed by Kush |
  | `KXETHY` | July 7, 2026 fee PDF, transcribed by Kush |
  | `KXGAMBLINGREPEAL` | July 7, 2026 fee PDF, transcribed by Kush |
  | `KXGREENLAND` | July 7, 2026 fee PDF, transcribed by Kush |
  | `KXIRANDEMOCRACY` | July 7, 2026 fee PDF, transcribed by Kush |
  | `KXLAYOFFSYINFO` | July 7, 2026 fee PDF, transcribed by Kush |
  | `KXPAHLAVIHEAD` | July 7, 2026 fee PDF, transcribed by Kush |
  | `KXEXPAND` | Kalshi live data, `/series` `fee_multiplier` = 0 on 2026-12-14 (not in the PDF list) |
  | `KXGDPYEAR` | Kalshi live data, `/series` `fee_multiplier` = 0 on 2026-12-14 (not in the PDF list) |
  | `KXNEXTIRANLEADER` | Kalshi live data, `/series` `fee_multiplier` = 0 on 2026-12-14 (not in the PDF list) |
  | `KXTRUMPOUT` | Kalshi live data, `/series` `fee_multiplier` = 0 on 2026-12-14 (not in the PDF list) |

  The same `/series` response showed 0.5 on one other series; it is treated as 1.

**[NEW] Selection rule (frozen now).**
- Metric: the **5th percentile** (cluster bootstrap by event, 10,000 resamples) of **net profit per dollar** =
  sum of (payoff - price - fee) / sum of (price + fee), on train.
- Eligible only with at least **300** train markets and **100** events.
- ...and a projected 300 markets and 100 events in the forward window, estimated from prices and
  metadata only. Otherwise round 2 could only say "inconclusive".
- Highest value wins, even if negative. Tie (within 0.01 percentage points): fewer families, then longer `h`,
  then lower number. If nothing qualifies, only the baseline goes forward.
- **Deflated figure:** using the same resamples for all N variants tried, subtract from the winner's estimate the
  95th percentile of the largest (resample - estimate) across variants. Also report the plain 5/N percentile.
- The winner is committed and tagged `select-v1` **before any forward outcome is read**.

### 4.2 [NEW] Round 2: confirmation (forward data)
- Data: markets with A after the freeze time, through the **end date** set by the rule below. Evaluated once, not
  before the later of 2027-04-15 and the end date + 15 days.
- **[NEW] End-date rule (counts and prices only, never outcomes).** Round 2 ends at the earliest month-end from
  2027-03-31 at which the baseline long shots collected so far give a detectable edge of **1.0c or less**, capped at
  2027-06-30. Month-end is 23:59:59 UTC. For month-end E: take every collected market with A <= E that passes rules
  4 and 6 for variant 1; `n` = their number; `var` = mean of bid x (1 - bid); `mw` = size-weighted cluster size
  (game clusters for sports, else events); `deff = 1 + (mw - 1) x 0.3`; `SE = sqrt(var x deff / n)`; detectable edge
  = `max(0.5c, 1.96 SE) + 0.8416 SE`. It is judged once close days through E + 14 are collected, before any outcome
  is read. Applied today to projected counts it gives **2027-03-31** (6.5).
- A market with A <= end date that had not closed 14 days after the end date is **left out; the excluded markets
  are counted and reported.** Days that could not be collected are listed with the result.
- **Two tests only:** the selected variant and the baseline (variant 1). Level **0.025** each, one-sided
  (Bonferroni over 2), including when the winner is the baseline.
- **[NEW] Pooled primary test:** all long shots together (YES mid under 10.5c). The three buckets (0, 2.5),
  [2.5, 5.5), [5.5, 10.5) and the context buckets above 10.5c are secondary and cannot produce a verdict.
- **Verdicts** for each test:
  - **Edge:** net mean above 0.5c per contract; lower bound above 0; same sign as train; still positive without
    the largest-contributing event and without the largest series; lower bound above 0 when clustering by the UTC
    date of A (P3); positive when every event weighs equally (P4).
  - **No edge:** upper bound of the net mean at most 0.5c.
  - **Inconclusive:** anything else, including under 300 eligible markets.
- **Forward census, not a sample.** Take every market in the window through the batch endpoint while
  it is still on the live tier (about 60 days), at least every 4 weeks. The collector keeps an allow-list of
  fields, so **no outcome is stored** until evaluation. Prices and metadata only. The collector
  (`research/collector/`) implements this text; where they differ, this text wins.
- **Game clustering.** For sports, events of the same game (same date-and-teams code in the event
  ticker across series) are one cluster.
- **2026 (2026-01-01 to the freeze)** is run for the two tests as secondary, labelled "already studied by others".

### 4.3 Always reported
By category (sports, economics, weather, other); the calibration slope (P7); the tail-aware spread run,
logit(ask) - logit(bid) <= 0.402 (P5); for 24 h variants, a quote no older than 24 h; A - 48 h; the F1 fee table; gross profit and
break-even fee coefficient; counts of every exclusion. None of these changes a verdict.
Gross mispricing that fees absorb is a result and gets written up as one.

### 4.4 Level 5 requirements (engineering)
- Read both candle formats (`close`/`volume` and `close_dollars`/`volume_fp`), fail on neither. Boundary test on
  `KXCPI-26SEP-T0.9` (16 price fields matched, #102, #103).
- Batch and single-market calls must agree (3 of 3 identical on 2026-12-14). Batch limits: 100 tickers, 10,000
  periods per call.
- Delete outcome fields on arrival during collection. Store gzip, UTC only; display with named zones; test the
  weather close in October and December.
- Forward collection lists by close day. The archive endpoint cannot filter by close date, so a collector more than
  about 60 days late (one observed cutoff) needs a slower manual recovery; it logs a GAP and does not skip silently.
- At most 1 request/second, resumable, stop under 3 GB free. Timings are from Phoenix over home internet on a
  fanless laptop: record charger state; heat can throttle it.

## 5. Still open
- Train-period eligibility and market count (6.2).
- Total number of markets since 2021 (not measured; step 1 of Level 5 counts it).
- Whether unfiltered `/historical/markets` paging really returns everything.
- The collector has been tested by hand, not yet under launchd.
- Whether `expected_expiration_time` is ever rewritten after the fact (`occurrence_datetime` is, see 3.4).
- Fee coefficient between the two dated schedules (2.2); settlement fee before 2026-07-07 is assumed none (2.3).

## 6. Power and download size

Pilot on 2026-12-14: 195 random recent events, 1,841 markets, prices and metadata only (outcome fields deleted on
arrival). Files `power_pilot.json`, `power_windows.json`. Close times 2026-10-22 to 2026-12-12.

### 6.1 Narrow windows
| Case | Candles full / window | KB full / window | Same quote at t* |
|---|---|---|---|
| CPI, Fed, payrolls, MLB, NYC weather | 37 to 4,114 / 3 to 70 | 13 to 1,234 / under 30 | yes, 5 of 5 |
| Quote older than 72 h (old payrolls market) | 23 / 0 | 7 / 0 | yes: both "no price" |

The Fed market is open 9,747 hours, over the 5,000-period limit, so its full history needs two calls.

### 6.2 What the pilot measured
| | h = 24 | h = 6 |
|---|---|---|
| Eligible | 15.3% | 26.1% |
| Long shots, share of markets | 2.44% (95%: 1.5 to 4.0%) | 7.39% (95%: 4.4 to 11.4%) |
| Favourites | 0.3% | 1.5% |
| Long shots / events | 45 / 31 | 136 / 46 |

- Sports: 88% of markets and 30 of the 31 long-shot events (h = 24). Economics 1, weather 0, other 0.
- Bucket (0, 2.5) holds 1 of 45: not testable on its own.
- **Overround after fees: none.** h = 24: 40 usable mutually exclusive events, 1 with bids over $1, 0 after fees.
  h = 6: 0 of 50. Family E will very likely fail the 300-market bar.
- Train-period (up to 2025) eligibility is **not measured**, and its mix differs (little sport before 2025).

### 6.3 Power, baseline (h = 24), level 0.025, design effect from correlation 0.3
"Edge found" = smallest true net edge that clears the 0.5c bar and the lower bound 80% of the time.

| Markets | Long shots | Events | Edge found (correlation 0 / 0.3 / 1) | P("no edge" if true edge is 0) | Hours at 1 req/s | Candles, gzip |
|---|---|---|---|---|---|---|
| 20,000 | 490 | 340 | 2.70 / 2.96 / 3.48c | 7% | 5.6 | 11 MB |
| 40,000 | 980 | 670 | 1.91 / 2.09 / 2.46c | 10% | 11 | 22 MB |
| 80,000 | 1,950 | 1,340 | 1.35 / 1.48 / 1.74c | 16% | 22 | 45 MB |
| 120,000 | 2,930 | 2,020 | 1.10 / 1.21 / 1.42c | 21% | 33 | 67 MB |
| Census, low (200,000) | 4,900 | 3,400 | about 0.94c | 32% | under 2 (batch) | 0.1 GB |
| **Census, central (790,000)** | **19,300** | **13,300** | **about 0.64c** | **85%** | **about 3 (batch)** | **0.45 GB** |

- Power is optimistic: the extra Edge conditions and same-day correlation lower it.
- Sample rows are per period, one request per market (archived data). Census rows assume about 70 markets per batch
  call, grouped by similar A (80 in one call worked; a full-size grouped run is untested).
- The census rows were a first estimate from 3.6 hours of close times. **6.5 replaces them.**

### 6.4 Pooled against three separate buckets (h = 24, 80,000 markets)
| Test | Long shots | Edge found |
|---|---|---|
| Pooled, level 0.025 | 1,950 | **1.48c** |
| 2.5 to 5.5c, level 0.025 / 3 | 870 | 1.84c |
| 5.5 to 10.5c, level 0.025 / 3 | 1,040 | 2.61c |
| 0 to 2.5c, level 0.025 / 3 | 40 | 4.9c |

Pooling wins when the bias is spread across buckets. **It loses when the bias sits in one:** an edge only in
2.5 to 5.5c would need 3.34c to show in the pool, against 1.84c tested alone.

### 6.5 [NEW] Round 2 window, every market (replaces the census rows of 6.3)
Daily volume re-measured from 48 random one-hour close windows (each hour of day twice, 2026-10-22 to 12-11):
**7,858 markets in the frame per day (95%: 6,421 to 9,221)**, out of 97,762 listed. Long-shot rates are the pilot's,
with the 2 h freshness rule on the near-expiry rows.

A from 2026-12-15 to **2027-03-31** (107 days, about 841,000 markets):

| Variant | Long shots, share | Expected long shots | Events | Edge found 80% of the time | Worst case* |
|---|---|---|---|---|---|
| Baseline, h = 24, 72 h | 2.44% (1.47 to 3.90) | **20,600** | 14,200 | **0.64c** | 0.77c |
| Near expiry, h = 6, 2 h | 5.76% (3.51 to 9.20) | **48,400** | 19,600 | **0.62c** | 0.85c |
| Near expiry, h = 1, 2 h | 2.50% (1.02 to 4.60) | **21,000** | 8,700 | **0.66c** | 1.43c |

\* Low volume, low long-shot rate and correlation 1 inside a cluster, all at once.

- The end rule needs about 4,300 baseline long shots for 1.0c. Volume could fall by about 79% and 03-31 would still
  pass. Extending to 06-30 would only move the baseline from 0.64c to 0.60c.
- Not in these numbers: season and growth (the windows are October to December), and game clustering across sports
  series, which the rule measures from the collected data. The baseline clusters could reach about 17 long shots per
  game, size-weighted, before 1.0c is missed.
- Monthly run, estimated: about 6,000 requests, 2 to 3 h, under 0.5 GB of download, about 0.1 to 0.15 GB kept.

## 7. Future separate studies (not part of prereg-v1)
- Polymarket replication of the same two-round design.
- A maker-order strategy (resting orders: fill probability and adverse selection need order-book data).
- Cross-venue comparison of the same events.

## 8. Sources
- Docs: [OpenAPI](https://docs.kalshi.com/openapi.yaml), [historical data](https://docs.kalshi.com/getting_started/historical_data),
  [fee rounding](https://docs.kalshi.com/getting_started/fee_rounding), [rate limits](https://docs.kalshi.com/getting_started/rate_limits),
  [market lifecycle](https://docs.kalshi.com/getting_started/market_lifecycle), [changelog](https://docs.kalshi.com/changelog)
- CFTC filings linked in section 2 (Kalshi's own documents, hosted by the regulator)

## 9. Deviations
None.
