# Doors: what a wall is, and what the node does about it

A site's door is the check between its page and its calls. The node learns a route by walking the page in a real
browser, so the walk is the one place that meets the door honestly. What it meets is kept on the route, so a later
call that meets the same wall is told what it is instead of mistaking it for the site drifting.

## The model

```
Door {
  kind        Cloudflare | Akamai | Radware | DataDome | PerimeterX | OwnSigning | Unknown
  statuses    the statuses the wall answers with (403, 429, 503)
  credential  the cookie the wall issues when it lets a browser through
  ttl         its life, from the Set-Cookie line's Max-Age
  earn        Recompute | Browser | BrowserOrOwner
}
```

`kind` is read from what the wall *answered with* — its headers, the cookies it set, the page it served — never from
a host. `earn` follows from whether the credential is device-bound: a vendor's token is sampled from a real browser
and scored at the edge, so only a browser earns a fresh one. A site's own refusal (its scripts, its rule) carries no
vendor's mark: it is `Unknown`, and the replay's value provenance is what diagnoses it.

`ttl` matters: a credential is worth keeping until its line says it runs out, and sending it after that is a wasted
call. Cookie metadata beside the jar carries the `Max-Age`, and a call drops expired cookies the way a browser does.

## What each class means for a call

| Class | The credential is… | What earns a fresh one | What the node does |
|---|---|---|---|
| `Cloudflare` | `cf_clearance`, bound to the client that solved the challenge | a browser that clears the challenge | reuse while it lives; a browser mint when the edge refuses |
| `Akamai` | `_abck` / `bm_sz`, a sensor sample scored at the edge | a browser in the site's profile, headed if the site says | reuse while it lives; a browser mint when refused |
| `Radware` | `reese84`, the same shape | a browser in the site's profile | reuse while it lives; headed if a headless profile is refused |
| `DataDome`, `PerimeterX` | `datadome` / `_px3` | a browser in the site's profile | as above |
| `OwnSigning` | none: the site signs its own calls | the signing bridge (`Class::Script`) | the value's provenance says which producer is missing |
| `Unknown` | none found | the site's own page earns it, by its own code (`Earn::Recompute`) | the door's page and scripts are run in the sandbox (`UNBROWSE_DOOR_PASS=1`), and the pass it writes joins the jar; a bare refusal with no page to run is the site's answer and earns nothing |

A check with no vendor's mark is the case this row exists for: a page that runs its own script, asks for nothing, links
nowhere on its site and says a few lines is a door whatever issued it (`page::a_door`, `graph::Door::met`), and a walk
that went on past it to the site's "access denied" was stopped at it (`Trace::door`, `stood_in_the_way`). Looks alone never
take a walk's calls away: an app's shell looks the same, and its answer may come from another domain (hn.algolia.com's
from `…-dsn.algolia.net`), so a walk that ended on such a page keeps its calls and replay judges them. A page whose scripts
only carry its data runs no code (`type="application/json"`, `ld+json`) and is no check at all. It is
`Unknown` and `Earn::Recompute`: nothing device-bound marks it, so its own code is what earns a fresh pass — the same
recompute a site's own signing gets, one step earlier.

A refusal with `earn: Recompute` never opens a browser: the refresh is the whole of what there was to do. A refusal
with a device-bound credential opens one browser in the site's profile, takes the credential it issues, and retries
the same chain browserless — one visit per TTL, not one per call.

## The solver, when the owner configures one

A check for a person is cleared by what the wall's own list names, in order (`refusal::Wall::sources`): the node's
solver first — it asks nobody — then the owner's browser session, then the node's own engine, and the owner last.
The solver is a pointer, not a payload: `UNBROWSE_CAPTCHA_SOLVER="<url>|<key>"`, `~/.config/unbrowse/solver.json`, or
for a node whose owner signed in on unbrowse.ai, Unbrowse's gateway (`unbrowse-rpc/src/captcha.js`), which puts
Unbrowse's own key in. No vendor is named in the engine; the protocol it speaks is the de-facto
`createTask`/`getTaskResult` one.

That order holds on every path that meets a wall, including a **learn**: a walk that ends at a check has the solver
asked for it before the owner is, and the pass it earns is kept in the site's jar so the walk runs again with it
(`learn::meet_the_check_with_the_solver`). It held on the call path only until 2026-12-07, so a node with a solver
still reported a walled learn as an honest wall — the QA report that found it is the reason this section exists.

Two walls the solver cannot do anything about, and the node says so instead of pretending:

- **A page that shows no check.** A site that turns a caller away with a page that holds no widget (a rate-limit or
  "come back later" interstitial) is the site's word. No token passes it; only time, a cleared session or another
  address does. The log says exactly that, and nothing is spent on it.
- **A challenge page solved from the solver's own address.** A proxyless solve earns a clearance bound to the solver's
  client and address, so the pass may be refused when the node sends it from its own. The answer is the site's, and
  the honest result is a wall that still stands.

## Reading a failed call

`UNBROWSE_REPLAY_DEBUG=1` prints, per step, every field's location and where it came from:

```
[debug] step 2 GET https://site.example/api/search
[debug]   Header("x-csrf-token"): jar x-csrf-token
[debug]   Cookie("sid"): from exchange 0 at SetCookie { name: "sid" }
[debug]   Header("x-ctx-wclient-req"): script https://cdn.site.example/app.js
```

- a field with no producer (`constant` / `unconfirmed`) is the one to look at when the site refuses;
- a `Door` error names the class and the credential, so a 403 is a wall, not a bug;
- a `Failed` with no class is the site's own rule: the values, not the caller, are the problem.

## What is not here, on purpose

The engine does not synthesize a vendor's token, extract a site's key from its bundle, replay a sensor sample, or
emulate the browser a challenge is scoring. Those are the vendors' checks, bound to a real client by design; forging
them is a per-site arms race that is both against the sites' terms and, for a product sold to enterprises, a
procurement blocker. The honest path is the one above: earn the credential with the real browser the node already
drives, keep it as long as its line allows, and spend nothing else.

If you have written authorization for a site, that site's integration can be scoped separately; it is not a general
feature of the engine.
