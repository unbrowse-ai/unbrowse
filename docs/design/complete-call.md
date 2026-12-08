# A complete call: trace from the root, join the answer, keep the flow

Status: design, 2026-12-05. Nothing here is built. The three graph nodes at the end are not in `unbrowse-graph` yet. They are added there before any code. Where this note and the graph disagree, the graph wins.

**The question.** A walk is a chain of calls that share values. How does one call return the whole record the page was made of, stay callable one step at a time when a later step needs a session the earlier step issued, and fill every token on the way from a vault reference it already holds or from the producer that issues it?

## The three layers

| Layer | What it ties together | What the agent sees |
|---|---|---|
| Value DAG | One request's values, from an earlier response, request, header, or replayed page, wasm, vm, or fingerprint code | Nothing, unless a value stays a caller slot |
| Answer join | Reads in one step that share a record id, or that hold a goal field the spine lacks | One record with the joined fields |
| Flow | Routes that share an issued session value | One handle, and a step list to call in order |

A call the agent named is the root. The trace walks that root's edges to the nodes that issue what it sends, resolves the nodes that have no producer first, and moves forward. That is `route.value-dag`'s leaves-first resolve, started from this root. Each token on the path is a vault reference. A live one is reused. A missing one is spawned, stored, and what every later node sees is the new reference.

## 1. The value DAG

`decide.value-dag` and `route.value-dag` already say this, and `decide.recompute-recall-browser` says the order when a node misses: recompute, else recall the first learn's value, else the browser. The browser's answer serves that call and repairs no route (`decide.no-repairs`).

Two graphs, one vocabulary:

- Inside a request, every sent value is a node.
- Across requests, a call is a node when a later call consumes its answer.

Proposers run cheapest first. The site's later answer is the judge. A proposal is kept only when it reproduces the walk.

1. Shared bytes in an earlier response, an earlier request, or a header. Structured JSON and headers come before a text span. `provenance::find_origin_on` is this reader today: it prefers the route's host, structured hits before text, and GET/HEAD before other methods. It reads earlier answers. The work here extends that reader to earlier requests' sent values and to headers, as one reader, not a second copy.
2. A transform of nodes already in hand: join, slice, encoding, hash, format. The closed `Expr` vocabulary stays closed. No new op.
3. The page's script at the write site: `PageFunction` (module, export, arguments as edges).
4. A write inside wasm, a vm, or fingerprint code: the same function node. The sandbox already compiles wasm and is handed the recorded fingerprint and storage (`learn/src/sandbox.rs`).
5. `PageBoot`: boot those scripts, read back the call they make.
6. `Program`: sandboxed generated code, kept only when it reproduces every sighting. Private to the route. Shared routes carry no code.
7. An opaque leaf. The x-ray names it. Recall the first learn's value only while the inputs match. Then the browser.

A text span of the walked page is a source only while that page's address is the same address. When the address is the caller's input, the span is a sighting. The proposer continues until it finds the request or the code that maps the caller's value to that span. Recall of walked bytes is valid for the walked inputs.

That is the class behind a warm call that stays on the first walk's answer. The live path serves the stored page as the first step's answer whenever every derived read of that page is a text span (`replay::carried_page`), and the body filler then reads the span out of that stored page. The span is a sighting of one walk. The id's node is the call or the script that computes it from the caller's value, and the search request is composed after that node. Re-fetching the stored page is not the producer.

A value the walk shows made anew on every call is never the session's and never a constant (`route.value-dag`). Two sightings that move, with nothing behind them, settle a fresh draw. The shape of a value on one sighting does not.

A write is never composed in and never sent twice (`ledger::writes`, `decide.no-repairs`).

## 2. Captcha tokens

A token the page submits is a node. The member node posts `createTask` and `getTaskResult` to the RPC worker. The worker drops any key the node sent, puts Unbrowse's solver key in, and relays to the solver (`unbrowse-rpc` `src/captcha.js`). Token tasks the relay accepts: reCAPTCHA v2, v2 Enterprise, v3, Turnstile, GeeTest, plus picture tasks. Caps: 50 tasks a day for one account, 1,000 a day for all members. A refusal comes back in the solver's own shape. A token the solver did not return is an honest failure. The node does not forge one.

Redeem is the request the walk showed. The cookie that redeem sets is the session, stored as a reference and spent browserless until its TTL.

A door that sets a clearance cookie and has no token field is earned by the browser that holds the session, once per TTL, then spent browserless until it lapses (`docs/DOORS.md`). A copied cookie is not a success. The engine does not extract a site key, replay a sensor, or emulate the scored client.

## 3. Descriptions on open values

Each caller input carries a description written from the walk: the name the page gave the field, where it sat, the role a later call used it for, and the walked example. An agent fills slots from descriptions. A value the DAG already sources has no slot.

The route-level description stays R2.22: a claim for finding the route, written by the contributor's agent, never evidence the route works. A description that contains instructions is quoted data (R2.25).

This is `route.param-description`. It cites `route.value-dag` and R2.22.

## 4. The joined answer

The learner still picks the call that answers the goal. That call is the spine. Other reads join onto it.

A read joins when either of these holds:

- The walk shows an identity of the spine's records (the id a record is filed under) also sent on that read. A price, a status, or a short shared word is not an identity.
- The read holds a goal field the spine lacks, and it is the site's own call.

Assets, a call that only reports the page address, and a door do not join.

The merge follows the walk. There is no invented fan-out. One reviews call for the whole list joins once, and each record receives the review fields of its own id. One reviews call for a single item joins for that item. A batch the walk sent as one body stays one call.

The reply is the spine's own JSON with joined fields written onto records that share the id. A join that shares no per-record id is a sibling under its description. `notes` name the parts. A joined call whose value cannot be sourced is omitted and named. The spine still returns. A missing review is left absent.

This is `route.answer-join`. It cites `route.value-dag`.

The fixture is `shop.example`: a price call and a rating call that share an item id join onto one record. A call that only shares a short common word does not join.

## 5. The flow

Search, hold, passengers, and pay are separate callable steps of one flow. They are not one `unbrowse_do` that runs from the first step through the last.

The thread is a value one call issues and a later call sends. That is the same reading as `handed_before_a_later_send`: a response, a `Set-Cookie`, or a header that a later request actually sends. An echo, where a response only says back something the request already carried, is not an issuer. Calls that share one such issued value are one flow. Each call that is itself an answer is a step. A read that exists only to feed the next call stays composed in front of that step.

Inside one step, price and reviews still join. Across steps, the flow threads session ids. A clearance cookie is jar state on the instance. A captcha token is the solver node in §2.

The flow instance is the set of references from one pass. It lives on the calling node, in the jar and the vault. A shared route publishes the step shape, the descriptions, which holes are session references, and which step writes. It carries no session values (`credential.never`). Another node that takes the listing starts its own instance by calling the first step.

Two bookings are two instances. A second search issues new values, so it gets new references and a new handle. The node does not merge them.

No new tool. `PRIMITIVES` stays the one entry. The existing call path takes the flow handle the way it already takes a vault reference. A step's reply carries the step's answer (joins already written), the flow handle, each step's description, the references that must be live before it can run, the caller slots still open, whether it writes, and references for the values later steps consume.

A passenger name stays a described slot. A booking id an earlier step issued has no caller slot. It is an edge to flow state.

The flow is live while every reference the next step needs is still inside the lifetime the site gave it: a cookie's `Max-Age`, or the reply's `Cache-Control` / `Expires` through `reply_lifetime`, capped at one hour (`LIFETIME_MAX`).

This is `route.flow`. It cites `route.value-dag`, `credential.reference`, `decide.session-references`, R1.36, R2.7, and R2.28.

## 6. Trace from the root, by reference

Every token is a vault reference, `vault:session:<site>:<handle>`, as `credential.reference` and `decide.session-references` already require. One reference per value. The handle is random, kept beside the value, never derived from it. The same value keeps the same reference for as long as this node holds it. The agent, the flow edge, the reply, and a shared route carry the reference. The bytes stay in the vault.

`fill_inputs` (`app/src/vault.rs`) is the one fill. It already fills a login reference (`vault:<site>:<account>`) and a card reference into a secret input of a route this node learned, and only toward that credential's own site over an encrypted connection (`Ref::fits`, `may_carry`, R2.7, R2.28). A session reference is the same fill for a value the site issued this visitor. Toward any other host the reference is refused. It is never expanded into a reply, a log, telemetry, a report, or a shared route. A site that echoes the value is said as the same reference. The reference dies when the jar is reminted, the site stops issuing the value, or another node holds it. Filling it then is a missing value.

The mask still decides which values are held (`session_held`, `credential.never`). What an agent reads where a held value stood is the reference.

Resolve, root first in the sense above:

1. The agent names a call: a step of a flow, or a single route.
2. The node builds the producer DAG of that call back to roots: value-DAG nodes, flow edges, captcha redeem, clearance.
3. For each token node, in producer-before-consumer order:
   - The vault holds a live reference that fits this site, this hole, this flow instance, and these inputs. That reference is the node. The producer does not run.
   - No such reference, and the producer is not a write. The producer runs. The issued bytes go into the vault. The node's value is the new reference.
   - The producer is a write, and the agent did not call that step. The trace stops and names the step. A later step does not spawn an earlier write to obtain a token.
4. Bytes are written into the request at send time, through the vault, toward the issuing site only.

| Token | Reuse while | Spawn when the vault has none |
|---|---|---|
| Session cookie, clearance cookie | The jar still holds it and its lifetime has not passed | The door's own earn: the browser once, or the redeem the walk showed |
| Captcha token | Solved, not yet redeemed, still fits this door | The RPC task. Redeem spends the token. The cookie redeem sets is the reference later calls reuse |
| Booking or flow id | The flow handle the agent passed still names it | The step that issued it, and only when that step was the call, once per handle |
| CSRF or bearer a read handed back | That read's reference is live and the flow instance matches | The read that issued it |

A value computed from a caller input is a DAG node, not a vault token. It is recomputed from the inputs of this call. The vault is not a cache of the first walk's answer.

A reference the agent passed is that handle, when it is live and fits. A flow handle names the references that instance holds. With neither, the vault's live reference for this site and this hole is reused when its inputs still match.

### Writes, lapse, payment

A step establishes a session when it is not a GET or HEAD and it set a cookie, sent a secret, or handed back the bearer a later step signs with (`establishes_session` in `graph.rs`). A write, in the ledger's sense, is sent once per handle. Calling the same write again on the same handle does not send it. The reply says the write already happened.

A lapsed session does not replay a write. When the step that issued the dead reference is itself the write, the reply says where the flow stopped, which reference died, and which step issued it. The way on is a new instance, or a remint that does not resend the write. The node does not guess whether an old booking id survives a new session.

A card charge is the step that asks the owner before it runs (R1.36). The harness stops on that step and names it. After the owner confirms, it runs once for that handle. A payment host is a step only when the walk called it and that host is bound to the site (R2.27, R2.28).

## What the code already does

| Piece | Where | What this design asks of it |
|---|---|---|
| Value vocabulary, lifetimes, leaves-first resolve | `route.value-dag`, `decide.value-dag`, `decide.recompute-recall-browser` | The proposers in §1, including wasm and fingerprint code, as nodes of that vocabulary |
| Common-value reader | `provenance::find_origin_on` | Also earlier sent values and headers, still one reader |
| Sandbox wasm and fingerprint | `learn/src/sandbox.rs` | The producer when the write site is wasm, a vm, or fingerprint code |
| Stored page served for text reads | `replay::carried_page` | A sighting, not the producer, when the page address is the caller's input |
| Session reference rule | `credential.reference`, `decide.session-references` | The handle every token node resolves to |
| Login and card fill | `vault::fill_inputs`, `Ref::fits`, `may_carry` | The same fill for `vault:session:<site>:<handle>` |
| Mask of held values | `app/src/session_held.rs` | Still decides what is held. The agent-facing form of a held value is the reference |
| Reply lifetime | `graph::reply_lifetime`, cap `LIFETIME_MAX` (one hour) | How long a reference stays reusable |
| Session-establishing step | `establishes_session` | Which step may issue the reference a later step reuses |
| Write once | `ledger::writes`, `decide.no-repairs` | A write spawned only as the step the agent called, once per handle |
| Solver relay | `unbrowse-rpc` `src/captcha.js`, `Source::Solver` | The spawn for a token field |
| Browser earn of a clearance | `docs/DOORS.md`, `Source::Engine` | The spawn for a door with no token field |
| One primitive list | `PRIMITIVES` in `app/src/api.rs` | The call path carries the flow handle. No tool beside that list |

## Graph nodes first

Add these in `unbrowse-graph` before code. Each stays a property of the walk. No site, vendor, or host name in the engine, the learner, or the transport.

| Node | Says |
|---|---|
| `route.param-description` | A caller slot carries a description written from the walk. A value the DAG sources has no slot. Cites `route.value-dag`, R2.22, R2.25. |
| `route.answer-join` | After the spine is picked, a read joins on a shared record identity or on a goal field the spine lacks. Cites `route.value-dag`. |
| `route.flow` | A call traces from its root. Every token is a `vault:session` reference. Reuse a live one. Spawn the producer only when the vault has none. A write runs once per handle, and only as the step the agent called. Cites `route.value-dag`, `credential.reference`, `decide.session-references`, R1.36, R2.7, R2.28. |

## Build order

1. The three graph nodes.
2. Shared-value edges across responses, requests, and headers. A text span of a page whose address is the caller's input does not close the search.
3. The code node, including wasm. Proof: a place id computed from the caller's value changes when that value changes, and the call stays off the browser.
4. Descriptions on the slots the caller still fills.
5. Joins after the spine is picked. The `shop.example` fixture above.
6. Flow edges from issued-then-sent across kept routes. The reply carries the handle, the step list, and the references. The call path fills them through the vault. A write runs once per handle. A dead reference names its issuer and does not resend a write.
7. One live proof at a time, on a fresh node, through the node's own tools. The x-ray shows the new edges and the issuer. A session value with no issuer stays an opaque leaf and is named. `new_break` is false when the second step fills the reference and the site accepts it.

## Proofs

Each proof is one site, driven as an agent, judged by reading the answer. A route is learned fresh. It is not edited by hand.

- **Joined record.** One shopping site. The reply's record carries the price and the rating of the same item. A second item returns that item's price and rating. The warm call stays off the browser. A missing rating is absent and named.
- **Recomputed input.** One fare search. The first learn uses the browser and returns that search's fares. A warm call with a second city stays off the browser, and the fares are the second city's. The place id is recomputed from the city. It is not the first walk's span.
- **Flow.** One booking-shaped site, after the two above. Call the later step with the reference the first step returned: the trace reuses it, the second request carries it, the browser stays shut, and the write does not run a second time. Call it with no live reference: the trace names the issuing step and does not invent a token. A second handle gets its own reference.

## Out of this plan

A new `Expr` op. A new tool beside `PRIMITIVES`. A site, vendor, or host name in the engine. A hand-edited route. A fan-out the walk did not make. A joined field the site did not return. A write sent twice. A token forged when the solver returned none. A clearance cookie copied onto another client. A session value published on a shared route. A vault reference filled toward any host but the one that issued it.
