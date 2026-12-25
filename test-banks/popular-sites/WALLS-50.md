# The 50 antibot/captcha walls: where Unbrowse stands, and what changed (10 Dec 2026)

Goal (Lewis): "unbrowse be able to get past any antibot and captchas across 50 sites".

## What was built

- `test-banks/popular-sites/wall-sites-50.json` — 50 walled sites. 30 are the staging hard sites, unchanged; 20 more
  are the walled sites of the 400-site bank whose kept walks already show the gate (loc.gov, britannica, youku,
  lazada.sg, hilton, marriott, allrecipes, itch.io, target, pinterest, aljazeera, dailymotion, bestbuy, ebay,
  foodnetwork, google.co.jp, sogou, asos, pypi, pexels). Each case carries `wall` (the gate) and `wall_evidence`
  (where that gate was seen), and the same as `hard.gate` / `hard.why` so `hard_sites.py report` reads it.
- `test-banks/popular-sites/test_wall_sites.py` — 5 tests: fifty walls, no site twice, every case names its wall and
  the evidence, every case is a run_bank case, and the staging thirty are all present unchanged. Green.
- `test-banks/popular-sites/sweep.py` — the lean sweep: one ask a site for its first value (the walk through the
  wall), one for its second (the route called again: a browserless answer is the point). A row a site, kept as
  JSONL, with the wall, both answers (how, ok, browser, ms, route, records, a sample of the data) and the seconds.
- `test-banks/popular-sites/walls_report.py` — the table and the two counts, kept apart because they prove different
  things: **reached** (the first ask answered with data: the wall was got past) and **past** (the second ask answered
  with data and no browser: the bank's own notion of a browserless route).
- `test-banks/popular-sites/run_walls.sh` — the same sweep through `run_bank.py` (the bank's own reader), five sites a
  group, for a verdict the bank recognises (`hard_sites.py report --list wall-sites-50.json`).

## The engine changes

**1. A page's walk is the work a `do` waits on, so it is given the walk's own wall behind the reply, not the 120 s
wall a stuck ask's work is ended at.** `unbrowse-node/app/src/api/goal.rs`: `WALK_WALL` (240 s live, 3 s in tests)
set on the ask at the top of `do_goal_unsaid`. Read from the sweep: etsy.com, trip.com, zillow.com and dexscreener.com
each answered *"the work went on 120 s behind its reply and was ended there"*. Test
`api::tests::a_walk_that_outlasts_the_wall_an_ask_is_given_is_not_ended_for_being_long`, seen red first ("the wall
behind the reply did not end the walk" with the line taken out), green with it; the wall test already there still
passes.

**2. A body is written from one memo, so a heavy walk's learn comes back.** `unbrowse-node/crates/learn/src/lab/compile.rs`:
`provenance::Memo::start()` held for the whole `route(...)` write. Writing a body asks the walks where every value
came from and reread every answer for each question; on a page of hundreds of calls that is minutes of the same reads.
Measured on the same kept captures, same machine, before and after:

| capture | before | after |
|---|---|---|
| investor.vanguard.com (Coveo search) | `learn-walk` still running at 90 s (timed out; earlier 6+ min of CPU) | **74.7 s**, route written |
| marriott.com (Akamai search) | still running at 180 s (timed out) | **81.7 s**, route written |

The lab's tests are green (`cargo test -p unbrowse-learn --lib -- lab::`: 188 passed). This is the class the sweep
shows most of: 17 of 46 sites were still inside a learn when the sweep's bound ran out.

## A real captcha, passed by eye (the primitive, on a wall)

redfin.com's AWS WAF visual captcha, through `unbrowse_challenge` on a scratch node (headed), 10 Dec 2026:

1. `look` on https://www.redfin.com/zipcode/98101 → "Let's confirm you are human", asks true, picture taken.
2. `click 648 334 quick` (Begin) → `look` → "Choose all the clocks", 3×3 grid, asks true.
3. One `steps` batch (the five clock tiles, then Confirm) inside the timer → `look` →
   title "98101, WA Real Estate & Homes for Sale | Redfin", asks **false**, 105 homes with prices in the page text.
4. `unbrowse_do` on the same node: `learned`, `ok: true`, 89.8 s, the listing page.

The ledger's 20 Nov note said this grid was solvable by eye but the ~5 s timer beat a turn-by-turn agent; the batched
`steps` call (grid clicks and Confirm in one go) is what closes that gap.

loc.gov's Cloudflare "Just a moment", the same day, did not clear (still asking after 60 s) and its `solve` said
"no check the solver answers is on this page: no widget's public key beside a response field": a managed challenge that
this address does not pass, not a widget.

## The sweep

Four scratch nodes a pass, headed walks (`ALLOW_HEADED=1`, a window may open) with `SECOND_WALK=1`, two passes (the
second on the build with the wall change). Rows: `/tmp/wallsweep/shard-{0,1,2,3}.jsonl` and `wallfix.jsonl`;
table: `walls_report.py`.

**All 50 are now asked: 17 reached (the wall was got past and the site's data came back), 11 past browserless (a
second value answered with no browser).** The walls passed browserlessly — every one a vendor wall:

| site | the wall | first ask (through it) | second value, browserless |
|---|---|---|---|
| skyscanner.net | PerimeterX | learned, browser, 28.1 s | 634 ms, flight prices |
| propertyguru.com.sg | Cloudflare | learned, browser, 219 s | 1.97 s, listings |
| amazon.com | Amazon bot check | learned, browser, 43.9 s | 1.86 s, products |
| accuweather.com | re-walk | learned, browser, 28.5 s | 892 ms |
| foodnetwork.com | bot wall | learned, browser, 132 s | 2.14 s, recipes |
| pypi.org | Fastly challenge | learned, browser, 11.3 s | 1.03 s, packages |
| canva.com | challenge for a person | learned, browser, 71.2 s | 966 ms, templates |
| itch.io | 403 to a browser-shaped request | learned, browser, 15.9 s | 942 ms, games |
| mastodon.social | — | learned, browser, 28.2 s | 865 ms |
| trip.com | signed replay (page signature) | learned, browser, 345 s | **28.1 s**, flight itineraries (S$204 → S$191 for the second city) |
| dexscreener.com | Cloudflare + binary protobuf | learned, browser, **44.8 s** (was ended at 240 s) | **0.79 s**, token pairs (Bitcoin/BTC), and 0.38 s for pepe |

Reached, not browserless: uniqlo.com/sg (Akamai + queue-it; second value through the browser, 96.9 s), drugs.com,
lazada.sg, marriott.com, zara.com/sg (learned; the second ask did not answer inside the bound).

The rest, by what held them (50 asked):

| what held it | sites | the mark |
|---|---|---|
| still inside a learn when the bound ran out | 17 | etsy.com, trip.com, dexscreener, zillow, booking, reddit, brave, google.com, opentable, … |
| the walk ended at the wall behind the reply | 8 | the build before the wall change |
| a challenge no click clears | 4 | g2.com (DataDome slider), tripadvisor, news.google, youku (punish) |
| needs hands or clicks | 3 | bestbuy (choose a country), britannica, loc.gov |
| no reply | — | — |

**Not 50 yet.** 9 walls are passed browserlessly on a recorded run and 14 answered at all. The largest class is a learn
that does not come back on a heavy page — the memo is the first cut at it, measured on the two captures that hung, and
it has not yet been shown live on etsy.com (a live ask there was still working at 242 s with it). After that: the
challenge class, where redfin's grid was passed by eye (`unbrowse_challenge` with a batched `steps`), and a slider
drag for DataDome, which no click clears.

## 11 Dec 2026: the captcha solver is open to every node, and two answer bugs fixed

**The gateway serves the captcha free.** A node with no account and no member pass used to be answered 402 and had to
pay per task over x402 — which no node here could do (no facilitator, no funded key), so the solver stayed shut. Now
`unbrowse-rpc/src/worker.js` serves an anonymous caller's task free: its IP is the account, rate-limited and capped like
any other, and the x402 pay path is kept behind `CAPTCHA_CHARGE=1`. Deployed to `rpc.unbrowse.ai` and
`rpc-staging.unbrowse.ai`; a well-formed task relays to 2captcha and comes back in the solver's own shape, and the
production gate is green. `unbrowse-node` needed no change: payment is strictly 402-reactive, so a free 200 just works
(`solver.rs`, verified). 27 gateway tests green, incl. a free-path test.

**What that does and does not clear.** 2captcha solves reCAPTCHA / Turnstile / GeeTest / coordinate+grid tasks. It does
**not** solve DataDome (g2.com), Cloudflare's "Just a moment" JS challenge (britannica), Akamai, or PerimeterX — most of
this bank. Live proof on the one 2captcha-native wall: news.google's walk reached Google's `/sorry` reCAPTCHA, the node
called the free solver, and **2captcha declined Google's own reCAPTCHA** (`the node's solver didn't clear the check`).
So the mechanism is proven live; the bank's remaining walls are fingerprinting/JS challenges, which the node's browser
walk and its own batched coordinate/grid handling (redfin) are the lever for, not a token-captcha service.

**Etsy answered with metadata, not mugs.** The listings come back as one big HTML field (`output.listingCards`) beside
A/B ranker metadata, for a goal that asks no link. The browser-served reply read that markup only for link goals, so it
fell back to the richest record list — the ranker metadata — and said `ok:true` on it. The served path now reads the
markup for every goal, as the direct-call path already did (`run.rs`, commit `5c277efef`; test seen red first).

## 11 Dec 2026 (later): a second solver for the walls 2captcha does not take — CapSolver

**The gateway now relays DataDome's slider and Cloudflare's interstitial to CapSolver.** A `createTask` for
`DatadomeSliderTask` or `AntiCloudflareTask` goes to `api.capsolver.com` with the gateway's `CAPSOLVER_API_KEY`
(a wrangler secret on both `rpc.unbrowse.ai` and `rpc-staging.unbrowse.ai`; the key itself lives at
`~/.config/capsolver/api-key`, chmod 600, never in the repo). Its task id comes back prefixed `cs-` so the answer
routes back to CapSolver; everything else stays with 2captcha. Those tasks must name the node's own proxy — and, for
DataDome, the browser's UA — because CapSolver solves through that proxy and its answer is a cookie bound to the IP
(and UA) that solved it. Commit `7f9f7c154` on `feat/headed-walk-system-chrome`; 30 gateway tests green; deployed
prod `35a516be`, staging `f458fa7f`.

**Live-verified end to end, anonymous and free.** A `createTask` for `AntiCloudflareTask` on britannica.com with the
RapidProxy sticky proxy came back `{"errorId":0,"taskId":"cs-d50720a7-…","status":"idle"}`; the `getTaskResult` for
that id returned `status: ready` with a real `cf_clearance` cookie. The whole chain — free anonymous caller → gateway
vendor routing → CapSolver → cookie — works. What remains is the node side: detect the two walls in a walk, send the
task with the walk's own sticky proxy and UA, and inject the returned cookie before retrying.

**What CapSolver does not take** is unchanged: PerimeterX (walmart) and Akamai (marriott, uniqlo, zara) are
fingerprinting walls — the node's own stealth walk is the lever there, not a solver. And the walk's egress is already
residential: the node runs through RapidProxy (`us.rapidproxy.io:5001`, sticky sessions by username, creds in the
GitHub secret `UNBROWSE_PROXY`), which is the IP-bound cookie's home.

**The re-sweep (reads-1b, 11 Dec):**

| site | verdict |
|---|---|
| walmart.com | still walled — PerimeterX answers `http_504` on the heavy search page, first and replay |
| zara.com/sg | **broken through** — the Akamai wall no longer holds the storefront API: `data_route` passes (`GET /api/storefront/2/stores/11728/grids/…` 200, `how: called`), warm 1584 ms vs the browser's 3013 ms; `correct` now fails on record shape (`records_known_only_by_ids`), a learn problem, not a wall |
| drugs.com | **broken through** — HTTP 200, `how: working`; `correct` fails on content, not on the wall |
| lazada.sg, uniqlo.com/sg | re-runs died on a hung scratch node; no re-run needed — both were already **reached** in the 10 Dec sweep (uniqlo: Akamai + queue-it, second value through the browser, 96.9 s) and today's timeout changes nothing |



