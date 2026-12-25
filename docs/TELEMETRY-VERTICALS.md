# Telemetry, use cases and verticals

Unbrowse is relaunched wrapped in a different product or vertical (a jobs board, a flight search, a shop checkout).
Each relaunch wants to know which of its own asks reach a first working call, so it can fix the funnel and the landing
page with its own users' data. This page says what telemetry keeps for that, what it deliberately does not, and the two
rules that make one vertical's numbers readable apart from another's.

## What a release sends

`node_start`, `tool_call`, `route_failed`, `fetch_failed` and `telemetry_choice` events, batched to
`telemetry.unbrowse.ai`
([`unbrowse-telemetry/`](../unbrowse-telemetry)), with the fields in the README's "What is sent" table
([`README.md`](../README.md)) and checked by both sides against
[`unbrowse-telemetry/schema.json`](../unbrowse-telemetry/schema.json):

| Field | What it carries |
|---|---|
| `event`, `version`, `os` | which event, the node's version, its operating system |
| `install_id` | a random id drawn once per install; names no person, account or machine |
| `tool`, `outcome`, `duration_ms`, `error_class` | which tool ran, whether it worked, how long, and a coarse failure class |
| `from` | on `node_start` only: the source tag the install was first started with |
| `intent` | on `tool_call` only: what the caller asked the tool to do, in its own words |
| `routes` | on `node_start` only: how many routes the node held when it started, a count and never a site |
| `choice` | on `telemetry_choice` only: `on` or `off`, sent once, including on the way off |

Never sent: URLs, sites or host names, page content, requests or answers, route ids, inputs, cookies, passwords,
passkeys, vault entries, keys, wallet addresses, user or machine names, or an IP address. `PRIVACY.md` says the same,
and the docs test holds the two together.

## The gap this fills

Until `intent`, a `tool_call` said *that* a call happened and whether it worked, not *what it was for*. Two installs
both calling `unbrowse_do` and both failing looked identical, though one was searching jobs and the other flights. A
vertical could count its drop-offs but could not tell which use case was dropping, or compare its landing page's
promise to the asks that actually arrive.

`intent` closes that without a new pipeline. The node already receives the caller's `goal` (or an `intent` the caller
names) on every tool call; it now scrubs those words with the same path a report's text takes (`report::scrub`), keeps
them to one line, cuts them to 140 characters, and sends them on `tool_call` only. The worker checks them against the
same shape (`intentOk`, `is_intent`): plain words, never a lone address, 1 to 140 characters. A sentence survives; a
URL, host, email or number inside it is a placeholder (`[url]`, `[email]`, `[number]`). A call with no `goal` sends no
`intent`, so nothing about a caller that did not offer words is inferred.

## The two rules that make a vertical's numbers its own

1. **One install, one tag.** A node keeps the first `from` tag it was started with in `~/.unbrowse/from.json` and never
   replaces it (`telemetry::keep_from`). An install's tag is therefore stable for its whole life, and a later start
   cannot move it into another vertical's numbers. A tag is 1 to 40 lowercase letters, digits and dashes; the
   convention is `<channel>` or `<product>-<channel>` (`fs-producthunt`, `jobs-hn`). Anyone copying an install line
   shares its tag, and the tag is visible in the line.
2. **`intent` and `from` never share an event.** `from` rides on `node_start` and `intent` on `tool_call`. A query
   joins them by `install_id`, which is how every question below reads a vertical's use cases: through the install's
   first tag, never from the call itself.

An install that never sent a tag is `direct`. Every question that splits by source says so, so the untagged remainder
is visible rather than silently pooled into a named vertical.

## Reading a vertical

`unbrowse-telemetry/queries.sql` answers the questions the stats door serves
(`GET https://telemetry.unbrowse.ai/v1/stats/<name>`, admin token required):

| Question | What it answers |
|---|---|
| `funnel_by_from` | the 12-week funnel per tag: installs, the ones that called, a first good call, one within 7 days, and who came back |
| `intents` | each use case, per tag and tool: its calls, the ones that answered ok, and how many installs asked it |
| `intents_by_week` | a vertical's vocabulary over 28 weeks: calls, calls carrying a use case, distinct use cases, asking installs, ok ones |
| `routes` | how much of the network each tag's installs carry: each install's latest count, summed, its largest and its average |
| `choices` | how the people behind each tag chose: standing installs by `on`/`off`, and when each last chose |

Read them together: `funnel_by_from` says whether a tag's people get to a first good call, and `intents` says which
asks they arrive with. A vertical whose landing page promises one job and whose `intents` are mostly another has a
message problem; one whose biggest use case is mostly failing has a route or coverage problem.

Every question counts a person's events only (`who = 'real'`): the release gate, the admin's own installs, internal
tags and source builds are set aside (UNB-303, UNB-315). Windows start at the start of a whole bucket, read from one
clock the worker binds, so a question asked at the same clock gives the same answer.

## Changing what is sent

Adding a field is one contract in three places, and their tests fail until all three agree:

1. `unbrowse-telemetry/schema.json` (`fields`, plus the field's own block when it rides on one event),
2. the worker's `src/schema.js` and the node's `telemetry.rs` lists, which both read the JSON's contract,
3. the column: `schema.sql`, the worker's `COLUMNS` and `ADDED_COLUMNS` (a store made before the field gets it from
   `migrate`), and the README's "What is sent" table plus `PRIVACY.md`.

A field that is a caller's own text is scrubbed before it is sent, checked by both sides in one shape, and allowed on
one event only, as `intent` is.
