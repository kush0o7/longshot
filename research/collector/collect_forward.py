#!/usr/bin/env python3
"""Round 2 forward collector. Prices and metadata only; outcome fields are never stored.

  run     collect if due (what launchd calls)
  status  what has been collected, and where the end-date rule stands
  test    one 1-hour close window into LONGSHOT_DIR, to check it works
Standard library only. Every stored time is UTC (epoch seconds or ...Z).
"""
import collections, datetime as dt, fcntl, glob, gzip, json, math, os, re, shutil, subprocess, sys, time
import urllib.error, urllib.request

API = "https://external-api.kalshi.com/trade-api/v2"
BASE = os.environ.get("LONGSHOT_DIR") or os.path.expanduser("~/Library/Application Support/longshot-collector")
DATA = os.path.join(BASE, "data")
STATE = os.path.join(BASE, "state.json")
MIN_FREE = 3 * 1024 ** 3                       # stop below 3 GB free
DUE_DAYS, BATTERY_OK_AFTER = 28, 45
FIRST_END, CAP = dt.date(2027, 3, 31), dt.date(2027, 6, 30)
SETTLE_DAYS = 14                               # a month-end is judged once close days to E+14 are in
TARGET_EDGE = 1.0                              # cents
KEEP = ("ticker", "event_ticker", "market_type", "open_time", "close_time", "expected_expiration_time",
        "latest_expiration_time", "early_close_condition", "mve_collection_ticker")
TRIGGER = re.compile(r"expire early|early (if|when)|if the event occurs", re.I)
FIXED = re.compile(r"regardless", re.I)
FIXED_PREFIX, FIXED_CATEGORY = "KXHIGH", "Climate and Weather"   # committed fixed-time rule
H = 3600
_last = [0.0]


class Stop(Exception):
    pass


def log(msg):
    print(dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"), msg, flush=True)


def ts(s):
    if not s:
        return None
    return int(dt.datetime.fromisoformat(re.sub(r"\.\d+", "", s).replace("Z", "+00:00")).timestamp())


def check_disk():
    free = shutil.disk_usage(BASE).free
    if free < MIN_FREE:
        raise Stop(f"disk: {free / 1024 ** 3:.1f} GB free, below the 3 GB floor")


def get(path):
    """One request, at most 1 per 1.1 s. Returns (status, parsed body or None)."""
    status = 0
    for attempt in range(5):
        time.sleep(max(0.0, 1.1 - (time.time() - _last[0])))
        _last[0] = time.time()
        req = urllib.request.Request(API + path, headers={"User-Agent": "longshot-research/0.1",
                                                          "Accept-Encoding": "gzip"})
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                raw = r.read()
                if r.headers.get("Content-Encoding") == "gzip":
                    raw = gzip.decompress(raw)
                return 200, json.loads(raw)
        except urllib.error.HTTPError as e:
            status = e.code
            if status in (401, 403):
                raise Stop(f"HTTP {status}: access refused, not retrying")
            if status not in (429, 500, 502, 503, 504):
                return status, None
        except (OSError, ValueError) as e:
            status = 0
            log(f"network problem: {type(e).__name__}")
        time.sleep(5 * 2 ** attempt)
    raise Stop(f"gave up after 5 tries (last status {status})")


def series_table():
    st, d = get("/series")
    if st != 200:
        raise Stop(f"/series returned {st}")
    return {s["ticker"]: [s.get("category"), s.get("fee_multiplier")] for s in d["series"]}


def anchor(m, series):
    """Scheduled time A (rule 3)."""
    o, c, x, l = (ts(m[k]) for k in ("open_time", "close_time", "expected_expiration_time", "latest_expiration_time"))
    prefix = m["event_ticker"].partition("-")[0]
    fixed_series = prefix.startswith(FIXED_PREFIX) and (series.get(prefix) or [None])[0] == FIXED_CATEGORY
    if FIXED.search(m["early_close_condition"] or "") or fixed_series:
        return c, "fixed"
    if x and l and o < x < l:
        return x, "expected"
    return c, "fallback"


def in_frame(m, a):
    return (m["market_type"] == "binary" and not m["mve_collection_ticker"]
            and not TRIGGER.search(m["early_close_condition"] or "")
            and ts(m["open_time"]) <= a - 24 * H)


def list_closed(lo, hi=None):
    """Markets by close time; hi=None also returns markets that have not closed yet."""
    cursor = ""
    while True:
        check_disk()
        st, d = get(f"/markets?limit=1000&mve_filter=exclude&min_close_ts={lo}"
                    + (f"&max_close_ts={hi}" if hi else "") + (f"&cursor={cursor}" if cursor else ""))
        if st != 200:
            raise Stop(f"listing returned {st}")
        for m in d["markets"]:
            yield {k: m.get(k) for k in KEEP}          # allow-list: nothing else survives
        cursor = d.get("cursor") or ""
        if not cursor or not d["markets"]:
            return


def batches(rows):
    """Group by A so one call stays within 100 tickers and 10,000 hourly periods."""
    part = []
    for r in sorted(rows, key=lambda r: r["A"]):
        if part and (len(part) == 100 or ((r["A"] - part[0]["A"]) // H + 121) * (len(part) + 1) > 10000):
            yield part
            part = []
        part.append(r)
    if part:
        yield part


def field(d, *names):
    """Live candles say close_dollars / volume_fp, archived ones close / volume. Fail on neither."""
    for n in names:
        if n in d:
            return d[n]
    raise Stop(f"unknown candle format: has {sorted(d)}, expected one of {names}")


def candles(part):
    check_disk()
    lo, hi = part[0]["A"] - 120 * H, part[-1]["A"] - H
    st, d = get("/markets/candlesticks?market_tickers=" + ",".join(r["ticker"] for r in part)
                + f"&start_ts={lo}&end_ts={hi}&period_interval=60")
    if st != 200:
        if len(part) > 1:
            candles(part[:len(part) // 2])
            candles(part[len(part) // 2:])
        else:
            part[0]["candles"] = None
            log(f"no candles for {part[0]['ticker']}: HTTP {st}")
        return
    got = {x["market_ticker"]: x["candlesticks"] for x in d["markets"]}
    for r in part:
        cs = got.get(r["ticker"])
        r["candles"] = None if cs is None else [
            [c["end_period_ts"], field(c["yes_bid"], "close_dollars", "close"),
             field(c["yes_ask"], "close_dollars", "close"), field(c, "volume_fp", "volume")]
            for c in cs if r["A"] - 120 * H <= c["end_period_ts"] <= r["A"] - H]


def collect_window(name, lo, hi, freeze, series):
    cap_ts = int(dt.datetime.combine(CAP, dt.time(23, 59, 59), dt.timezone.utc).timestamp())
    rows, listed = [], 0
    for m in list_closed(lo, hi):
        listed += 1
        a, src = anchor(m, series)
        if freeze < a <= cap_ts and in_frame(m, a):
            rows.append(dict(m, A=a, A_source=src))
    for part in batches(rows):
        candles(part)
    os.makedirs(DATA, exist_ok=True)
    tmp = os.path.join(DATA, name + ".tmp")
    with gzip.open(tmp, "wt") as f:
        for r in rows:
            f.write(json.dumps(r, separators=(",", ":")) + "\n")
    os.replace(tmp, os.path.join(DATA, name + ".jsonl.gz"))
    log(f"{name}: listed {listed}, kept {len(rows)}, without candle data {sum(r['candles'] is None for r in rows)}")


def baseline_quote(r, h=24, max_age=72):
    """Rules 4 and 6: the long-shot quote h hours before A, or None."""
    t = r["A"] - h * H
    if not (ts(r["open_time"]) <= t < ts(r["close_time"])):
        return None
    c = max((c for c in r["candles"] or [] if c[0] <= t and t - c[0] <= max_age * H), default=None,
            key=lambda c: c[0])
    if c is None:
        return None
    b, a = float(c[1] or 0), float(c[2] or 1)
    if b > 0 and a < 1 and a - b <= 0.03 + 1e-9 and (a + b) / 2 < 0.105:
        return b
    return None


def edge_at(end, series):
    """Detectable edge (cents, 80% of the time) from baseline long shots with A <= end. Prices only."""
    end_ts = int(dt.datetime.combine(end, dt.time(23, 59, 59), dt.timezone.utc).timestamp())
    seen, bids, clusters = set(), [], collections.Counter()
    for path in sorted(glob.glob(os.path.join(DATA, "*.jsonl.gz"))):
        with gzip.open(path, "rt") as f:
            for line in f:
                r = json.loads(line)
                if r["A"] > end_ts or r["ticker"] in seen:
                    continue
                seen.add(r["ticker"])
                b = baseline_quote(r)
                if b is None:
                    continue
                prefix, _, code = r["event_ticker"].partition("-")
                sports = (series.get(prefix) or [None])[0] == "Sports"
                bids.append(b)
                clusters[("game", code) if sports else ("event", r["event_ticker"])] += 1
    n = len(bids)
    if not n:
        return 0, 0, None
    var = sum(b * (1 - b) for b in bids) / n
    mw = sum(v * v for v in clusters.values()) / n
    se = 100 * math.sqrt(var * (1 + (mw - 1) * 0.3) / n)
    return n, len(clusters), max(0.5, 1.95996 * se) + 0.84162 * se


def count_left_out(end, freeze, series):
    """Frame markets with A <= end that had not closed 14 days after the end date. Counted, never fetched."""
    end_ts = int(dt.datetime.combine(end, dt.time(23, 59, 59), dt.timezone.utc).timestamp())
    after = int(dt.datetime.combine(end + dt.timedelta(SETTLE_DAYS + 1), dt.time(), dt.timezone.utc).timestamp())
    n = 0
    for m in list_closed(after):
        a = anchor(m, series)[0]
        if freeze < a <= end_ts and in_frame(m, a):
            n += 1
    return n


def load_state():
    try:
        with open(STATE) as f:
            return json.load(f)
    except FileNotFoundError:
        return {"days": [], "gaps": [], "last_success": None, "end_date": None, "left_out": None}


def save_state(s):
    with open(STATE + ".tmp", "w") as f:
        json.dump(s, f, indent=1)
    os.replace(STATE + ".tmp", STATE)


def apply_end_rule(state, series):
    if state["end_date"] or not state["days"]:
        return
    done_to = dt.date.fromisoformat(max(state["days"]))
    for end in (FIRST_END, dt.date(2027, 4, 30), dt.date(2027, 5, 31), CAP):
        if done_to < end + dt.timedelta(SETTLE_DAYS):
            return
        n, k, edge = edge_at(end, series)
        ok = edge is not None and edge <= TARGET_EDGE
        log(f"end rule {end}: long shots {n}, clusters {k}, detectable edge {edge and round(edge, 2)}c")
        if ok or end == CAP:
            state["end_date"] = end.isoformat()
            save_state(state)
            log(f"ROUND 2 END DATE: {end} ({'edge target met' if ok else 'cap reached'})")
            return


def run():
    with open(os.path.join(BASE, "config.json")) as f:
        config = json.load(f)
    log(f"run: code {config['commit']} (tag {config['tag']}), freeze {config['freeze_utc']}")
    check_disk()
    freeze = ts(config["freeze_utc"])
    state = load_state()
    now = dt.datetime.now(dt.timezone.utc)
    age = (now - dt.datetime.fromtimestamp(ts(state["last_success"]), dt.timezone.utc)).days \
        if state["last_success"] else None
    on_ac = "AC Power" in subprocess.run(["pmset", "-g", "batt"], capture_output=True, text=True).stdout
    if state["end_date"] and state.get("left_out") is not None:
        return log(f"nothing to do: round 2 ended {state['end_date']}")
    if age is not None and age < DUE_DAYS and not state["end_date"]:
        return log(f"not due: last success {age} days ago")
    overdue = age is not None and age >= BATTERY_OK_AFTER
    if not on_ac and not overdue:
        return log("due, but on battery: waiting for the charger")
    log(f"starting; power={'charger' if on_ac else 'battery'}; heat can throttle this fanless Mac")
    series = series_table()
    st, cut = get("/historical/cutoff")
    if st != 200:
        raise Stop(f"cutoff returned {st}")
    cutoff_day = dt.datetime.fromtimestamp(ts(cut["market_settled_ts"]), dt.timezone.utc).date()
    day = dt.datetime.fromtimestamp(freeze, dt.timezone.utc).date() - dt.timedelta(2)
    last = min(now.date() - dt.timedelta(2), CAP + dt.timedelta(SETTLE_DAYS))
    while day <= last and not state["end_date"]:
        if day.isoformat() not in state["days"]:
            if day < cutoff_day:
                log(f"GAP {day}: already archived (cutoff {cutoff_day}); needs a manual recovery run")
                state["gaps"] = sorted(set(state["gaps"]) | {day.isoformat()})
            else:
                lo = int(dt.datetime.combine(day, dt.time(), dt.timezone.utc).timestamp())
                collect_window(day.isoformat(), lo, lo + 86399, freeze, series)
                state["days"].append(day.isoformat())
            save_state(state)
            apply_end_rule(state, series)
        day += dt.timedelta(1)
    if state["end_date"] and state.get("left_out") is None:
        state["left_out"] = count_left_out(dt.date.fromisoformat(state["end_date"]), freeze, series)
        save_state(state)
        log(f"left out (not closed {SETTLE_DAYS} days after the end date): {state['left_out']} markets")
    with open(os.path.join(BASE, "series_" + now.strftime("%Y-%m-%d") + ".json"), "w") as f:
        json.dump(series, f)                           # dated fee-multiplier evidence
    state["last_success"] = now.strftime("%Y-%m-%dT%H:%M:%SZ")
    save_state(state)
    log(f"SUCCESS: {len(state['days'])} close days held, {len(state['gaps'])} gaps")


def status():
    state = load_state()
    if os.path.exists(os.path.join(BASE, "config.json")):
        with open(os.path.join(BASE, "config.json")) as f:
            c = json.load(f)
        log(f"code {c['commit']} (tag {c['tag']}), freeze {c['freeze_utc']}")
    files = sorted(glob.glob(os.path.join(DATA, "*.jsonl.gz")))
    log(f"last success: {state['last_success']}  end date: {state['end_date'] or 'not decided'}")
    log(f"close days held: {len(state['days'])} {min(state['days'], default='')}..{max(state['days'], default='')}")
    log(f"gaps: {state['gaps'] or 'none'}")
    log(f"markets left out as not closed in time: {'counted after the end date' if state.get('left_out') is None else state['left_out']}")
    log(f"data: {len(files)} files, {sum(map(os.path.getsize, files)) / 1e6:.1f} MB")
    snaps = sorted(glob.glob(os.path.join(BASE, "series_*.json")))
    series = json.load(open(snaps[-1])) if snaps else {}
    n, k, edge = edge_at(CAP, series)
    log(f"baseline long shots so far: {n} in {k} clusters; detectable edge {edge and round(edge, 2)}c")


def test():
    if not os.environ.get("LONGSHOT_DIR"):
        sys.exit("test needs LONGSHOT_DIR set to a throwaway folder")
    os.makedirs(BASE, exist_ok=True)
    now = int(time.time())
    lo = (now - 3 * 86400) // H * H
    series = series_table()
    collect_window("test", lo, lo + H - 1, now - 10 * 86400, series)
    with open(os.path.join(BASE, "series_test.json"), "w") as f:
        json.dump(series, f)
    status()


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else ""
    if cmd not in ("run", "status", "test"):
        sys.exit(__doc__)
    os.makedirs(BASE, exist_ok=True)
    try:
        if cmd == "status":
            status()
        else:
            lock = open(os.path.join(BASE, "lock"), "w")
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                sys.exit("another run is in progress")
            run() if cmd == "run" else test()
    except Stop as e:
        log(f"STOPPED: {e}")
        sys.exit(1)
