// rpc.unbrowse.ai: Arc's JSON-RPC for the nodes of Privy-registered owners, relayed to the provider Unbrowse pays for.
//
//   POST /members                  the link page, with the owner's Privy access token and the node's address: the node
//                                  becomes a member under that Privy user (at most MAX_NODES_PER_USER of them)
//   POST /<network>/<pass>         a member node's JSON-RPC, one call or a batch; <pass> is <node>.<expiry>.<signature>,
//                                  signed by the node's own key (gate.js `passMessage`)
//   POST /clef/<pass>/v1/systemone  a member node's full Clef (27B) request, free via Workers AI
//   POST /clef/v1/systemone         a free public Clef or Clef Flash request, rate-limited by IP
//   POST /<network>/<pass>/createTask, /getTaskResult
//                                  a member node's captcha task, relayed to the solver Unbrowse pays for (captcha.js)
//
// A member node's gas is Unbrowse's: the first time it reads a network here holding less than drip.js LOW_WEI there, it
// is sent DRIP_WEI from the gas wallet (GAS_KEY), once a node a network, within a daily budget (drip.js).
//
// The providers' keys/URLs are secrets (RPC_URL_ARC_MAINNET, RPC_URL_ARC_TESTNET, ALCHEMY_KEY fallback, SOLVER_KEY, CAPSOLVER_API_KEY), never in anything a node sees. Nothing a request carries
// is logged.

import { DurableObject } from "cloudflare:workers";
import { NETWORKS, MAX_BATCH, MAX_RPC_BODY_BYTES, readRpcBody, privyUser, readPass, refusal, staticAnswer, cachedMember, withinRate, upstreamUrl } from "./gate.js";
import { CLEF_SCOPE, readClefInput, answerClef, clefRefusal } from "./clef.js";
import { x402Config, readPaymentHeader, paymentRequiredResponse, verifyPaymentHeader, callFacilitator, encodePaymentResponse } from "./x402.js";
import { DRIP_WEI, LOW_WEI, DAILY_WEI, UNFUNDED_HOLD_MS, RATE_LIMIT_HOLD_MS, day, dripCost, feeCap, send, withheld, walletOf, isInsufficientFundsError } from "./drip.js";
import { RpcCache, cacheKey, cachePolicy } from "./cache.js";
import { SOLVER, CAPSOLVER, CALLS, MAX_BODY_BYTES, vendorOf, vendorOfId, csId, taskRefusal, taskIdOf, forSolver, overCap, solverError, fallbackFor, shouldFailover } from "./captcha.js";
import { answer } from "./exit.js";

/** How many nodes one Privy user may have as members. */
const MAX_NODES_PER_USER = 10;
/** How long a Worker keeps Privy's published keys before reading them again (a membership: gate.js `cachedMember`). */
const JWKS_TTL_MS = 10 * 60 * 1000;
/** The headers `Members.headers` keeps, about 2 KiB each: over an hour of Arc's blocks. */
const MAX_KEPT_HEADERS = 10_000;
/** How long Members.gas remembers a node already held >= LOW_WEI so Worker isolate recycles do not re-poll upstream eth_getBalance. */
const FUNDED_CHECK_COOLDOWN_MS = 6 * 60 * 60 * 1000;

const json = (body, status = 200, headers = {}) => Response.json(body, { status, headers: { "cache-control": "no-store", ...headers } });
const rpcError = (id, code, message, status = 200) => json({ jsonrpc: "2.0", id: id ?? null, error: { code, message } }, status);

/** The members: each node's address and the Privy user who signed it in. */
export class Members extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.sql = ctx.storage.sql;
    this.sql.exec("CREATE TABLE IF NOT EXISTS members (node TEXT PRIMARY KEY, user TEXT NOT NULL, at INTEGER NOT NULL)");
    this.sql.exec("CREATE INDEX IF NOT EXISTS members_user ON members (user)");
    this.sql.exec("CREATE TABLE IF NOT EXISTS drips (node TEXT NOT NULL, network TEXT NOT NULL, tx TEXT, wei TEXT NOT NULL, day INTEGER NOT NULL, PRIMARY KEY (node, network))");
    this.sql.exec("CREATE TABLE IF NOT EXISTS drip_hold (network TEXT PRIMARY KEY, until_ms INTEGER NOT NULL, why TEXT NOT NULL)");
    this.sql.exec("CREATE TABLE IF NOT EXISTS drip_checked (node TEXT NOT NULL, network TEXT NOT NULL, until_ms INTEGER NOT NULL, PRIMARY KEY (node, network))");
    this.sql.exec("CREATE TABLE IF NOT EXISTS tasks (slot INTEGER PRIMARY KEY AUTOINCREMENT, task TEXT, node TEXT NOT NULL, user TEXT NOT NULL, day INTEGER NOT NULL)");
    this.sql.exec("CREATE INDEX IF NOT EXISTS tasks_day ON tasks (day, user)");
    this.sql.exec("CREATE TABLE IF NOT EXISTS x402_nonces (network TEXT NOT NULL, payer TEXT NOT NULL, nonce TEXT NOT NULL, amount TEXT NOT NULL, status TEXT NOT NULL, tx TEXT, at INTEGER NOT NULL, PRIMARY KEY (network, payer, nonce))");
  }

  /** Atomically reserves a single-use EIP-3009 nonce before verification/settlement (`spec/clef_x402.qnt`). */
  async reservePayment(network, payer, nonce, amount, at) {
    const existing = this.sql
      .exec("SELECT status FROM x402_nonces WHERE network = ? AND payer = ? AND nonce = ?", network, payer, nonce)
      .toArray()[0];
    if (existing) return { ok: false, status: existing.status };
    this.sql.exec(
      "INSERT INTO x402_nonces (network, payer, nonce, amount, status, tx, at) VALUES (?, ?, ?, ?, 'reserved', NULL, ?)",
      network,
      payer,
      nonce,
      amount,
      at,
    );
    return { ok: true };
  }

  /** Marks a reserved nonce settled (`tx`), uncertain (ambiguous network error), or releases it pre-settlement. */
  async finalizePayment(network, payer, nonce, status, tx = null) {
    if (status === "release") {
      this.sql.exec(
        "DELETE FROM x402_nonces WHERE network = ? AND payer = ? AND nonce = ? AND status = 'reserved'",
        network,
        payer,
        nonce,
      );
      return;
    }
    this.sql.exec(
      "UPDATE x402_nonces SET status = ?, tx = ? WHERE network = ? AND payer = ? AND nonce = ? AND status = 'reserved'",
      status,
      tx,
      network,
      payer,
      nonce,
    );
  }

  /** A slot for one captcha task by `node` today, counted against its Privy user's day and every member's before the
   *  task is sent (so two at once can't both pass the cap), or why not. `user` names the day's account for a caller who
   *  is not a member: an address that paid for the task (x402), which is its own account. */
  async reserveTask(node, today, user = null) {
    const owner = this.sql.exec("SELECT user FROM members WHERE node = ?", node).toArray()[0];
    if (!owner && !user) return { why: "this node isn't a member" };
    const account = owner ? owner.user : user;
    const mine = this.sql.exec("SELECT COUNT(*) AS n FROM tasks WHERE day = ? AND user = ?", today, account).one().n;
    const all = this.sql.exec("SELECT COUNT(*) AS n FROM tasks WHERE day = ?", today).one().n;
    const why = overCap(mine, all);
    if (why) return { why };
    this.sql.exec("INSERT INTO tasks (task, node, user, day) VALUES (NULL, ?, ?, ?)", node, account, today);
    return { slot: this.sql.exec("SELECT last_insert_rowid() AS id").one().id };
  }

  /** The solver's id for the task in `slot`, or, when the solver started none, the slot given back. */
  async settleTask(slot, task) {
    if (task) this.sql.exec("UPDATE tasks SET task = ? WHERE slot = ?", task, slot);
    else this.sql.exec("DELETE FROM tasks WHERE slot = ?", slot);
  }

  /** Whether `node` started the task `task`: a node reads only its own tasks' answers. */
  async ownsTask(node, task) {
    return this.sql.exec("SELECT 1 FROM tasks WHERE task = ? AND node = ?", task, node).toArray().length > 0;
  }

  /** Who started the task `task`, or null: a caller with no member pass polls the task it paid for by this. */
  async ownerOfTask(task) {
    const found = this.sql.exec("SELECT node FROM tasks WHERE task = ?", task).toArray()[0];
    return found ? found.node : null;
  }

  /** Gasses `node` on `network` when it is due (drip.js `withheld`): one send at a time, so the gas wallet's nonces never
   *  race, and recorded before it goes out, so a node is never sent two. Holds the network briefly when the gas wallet
   *  cannot pay or upstream rate-limits so every new isolate doesn't repeat the same failing send. */
  async gas(node, network, chainId, upstream) {
    if (!this.env.GAS_KEY) return { why: "no gas wallet" };
    return this.ctx.blockConcurrencyWhile(async () => {
      const nowMs = Date.now();
      const hold = this.sql.exec("SELECT until_ms, why FROM drip_hold WHERE network = ?", network).toArray()[0];
      if (hold && hold.until_ms > nowMs) return { why: `drips held on ${network}: ${hold.why}` };
      const today = day(nowMs);
      const sentBefore = this.sql.exec("SELECT 1 FROM drips WHERE node = ? AND network = ?", node, network).toArray().length > 0;
      if (sentBefore) return { why: withheld({ sentBefore: true, spentToday: 0n, balance: 0n }) };
      const checked = this.sql.exec("SELECT until_ms FROM drip_checked WHERE node = ? AND network = ?", node, network).toArray()[0];
      if (checked && Number(checked.until_ms) > nowMs) return { why: withheld({ sentBefore: false, spentToday: 0n, balance: LOW_WEI }) };
      const spentToday = this.sql
        .exec("SELECT wei FROM drips WHERE network = ? AND day = ?", network, today)
        .toArray()
        .reduce((sum, r) => sum + BigInt(r.wei), 0n);
      if (spentToday + DRIP_WEI > DAILY_WEI) return { why: withheld({ sentBefore: false, spentToday, balance: 0n }) };
      const setHold = (ms, why) => {
        this.sql.exec(
          "INSERT INTO drip_hold (network, until_ms, why) VALUES (?, ?, ?) ON CONFLICT(network) DO UPDATE SET until_ms = excluded.until_ms, why = excluded.why",
          network,
          Date.now() + ms,
          why,
        );
      };
      const rpc = async (method, params) => {
        const r = await fetch(upstream, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }) });
        if (r.status === 429) {
          setHold(RATE_LIMIT_HOLD_MS, "upstream rate limit (429)");
          throw new Error(`${method}: HTTP 429`);
        }
        const body = await r.json();
        if (body.error) throw new Error(`${method}: ${body.error.message}`);
        return body.result;
      };
      const balance = BigInt(await rpc("eth_getBalance", [node, "latest"]));
      if (balance >= LOW_WEI) {
        this.sql.exec(
          "INSERT INTO drip_checked (node, network, until_ms) VALUES (?, ?, ?) ON CONFLICT(node, network) DO UPDATE SET until_ms = excluded.until_ms",
          node,
          network,
          Date.now() + FUNDED_CHECK_COOLDOWN_MS,
        );
        return { why: withheld({ sentBefore: false, spentToday, balance }) };
      }
      const fee = await feeCap(rpc);
      const cost = dripCost(fee);
      const why = withheld({ sentBefore, spentToday, balance, cost });
      if (why) return { why };
      const gasWalletBal = BigInt(await rpc("eth_getBalance", [walletOf(this.env.GAS_KEY), "latest"]));
      if (gasWalletBal < cost) {
        const reason = `gas wallet cannot pay drip (${gasWalletBal} < ${cost})`;
        setHold(UNFUNDED_HOLD_MS, reason);
        return { why: reason };
      }
      this.sql.exec("INSERT INTO drips (node, network, tx, wei, day) VALUES (?, ?, NULL, ?, ?)", node, network, cost.toString(), today);
      try {
        const tx = await send(rpc, this.env.GAS_KEY, chainId, node, DRIP_WEI, fee);
        this.sql.exec("UPDATE drips SET tx = ? WHERE node = ? AND network = ?", tx, node, network);
        return { tx };
      } catch (e) {
        // Nothing went out: the node may be gassed on a later read.
        this.sql.exec("DELETE FROM drips WHERE node = ? AND network = ? AND tx IS NULL", node, network);
        const msg = String(e.message || e);
        if (isInsufficientFundsError(msg)) setHold(UNFUNDED_HOLD_MS, msg);
        return { why: msg };
      }
    });
  }

  /** The headers of blocks `numbers` (hex) on `network`, in that order, `null` for one not served: each bought from the
   *  provider once for every node. A node following the chain reads every block's header, and the edge cache is one a
   *  region, so eight nodes in eight regions bought each header eight times: 84% of what the provider billed (24 December
   *  2026). Asked of the object named `headers:<network>`, never of the member list. A header is only what the RPC says:
   *  a node rehashes each and asks again by hash for one that isn't on its chain, so one kept here can't mislead it. */
  async headers(network, numbers) {
    this.kept ??= new Map();
    this.coming ??= new Map();
    const missing = [...new Set(numbers)].filter((n) => !this.kept.has(n) && !this.coming.has(n));
    if (missing.length) {
      const bought = this.buyHeaders(network, missing);
      for (const n of missing) this.coming.set(n, bought);
    }
    const waits = new Set(numbers.map((n) => this.coming.get(n)).filter(Boolean));
    const fresh = Object.assign({}, ...(await Promise.all(waits)));
    return numbers.map((n) => this.kept.get(n) ?? fresh[n] ?? null);
  }

  /** Buys `numbers`' headers in one batch and keeps those served, the longest kept going first. What didn't come is
   *  absent, never an error: the caller asks for it as it would have. */
  async buyHeaders(network, numbers) {
    const got = {};
    try {
      const calls = numbers.map((n, id) => ({ jsonrpc: "2.0", id, method: "eth_getBlockByNumber", params: [n, false] }));
      const r = await postUpstream(upstreamUrl(network, this.env), calls, { retry429: true });
      const answers = r.ok ? await r.json() : [];
      for (const a of Array.isArray(answers) ? answers : []) {
        const n = numbers[a?.id];
        if (n === undefined || a.error || a.result?.number !== n) continue;
        got[n] = a.result;
        this.kept.set(n, a.result);
      }
      for (const n of this.kept.keys()) {
        if (this.kept.size <= MAX_KEPT_HEADERS) break;
        this.kept.delete(n);
      }
    } catch {
      // Unreachable, or an answer that doesn't read: nothing came.
    } finally {
      for (const n of numbers) this.coming.delete(n);
    }
    return got;
  }

  /** Whether `node` is a member. */
  async has(node) {
    return this.sql.exec("SELECT 1 FROM members WHERE node = ?", node).toArray().length > 0;
  }

  /** Makes `node` a member under `user`, unless that user has the most nodes already. A node signed in again by
   *  another user moves to them. */
  async join(node, user, at) {
    const mine = this.sql.exec("SELECT node FROM members WHERE user = ?", user).toArray().map((r) => r.node);
    if (!mine.includes(node) && mine.length >= MAX_NODES_PER_USER) return { ok: false, why: `a Privy account has at most ${MAX_NODES_PER_USER} nodes` };
    this.sql.exec("INSERT INTO members (node, user, at) VALUES (?, ?, ?) ON CONFLICT(node) DO UPDATE SET user = excluded.user, at = excluded.at", node, user, at);
    return { ok: true };
  }
}

let jwksCache = { at: 0, keys: null };
/** The nodes this Worker has asked the member list to gas, a network each: the list itself decides (once a node). */
const gassed = new Set();
const memberCache = new Map();
let rpcCache = new RpcCache();

/** Resets or replaces the isolate's RPC read cache (used by tests to inject fake clocks or mock edge caches). */
export function resetRpcCache(opts) {
  rpcCache = new RpcCache(opts);
  return rpcCache;
}

async function jwks(env) {
  if (jwksCache.keys && Date.now() - jwksCache.at < JWKS_TTL_MS) return jwksCache.keys;
  const r = await fetch(`https://auth.privy.io/api/v1/apps/${env.PRIVY_APP_ID}/jwks.json`);
  if (!r.ok) throw new Error(`Privy's keys: HTTP ${r.status}`);
  jwksCache = { at: Date.now(), keys: await r.json() };
  return jwksCache.keys;
}

const members = (env) => env.MEMBERS.get(env.MEMBERS.idFromName("members"));

async function isMember(env, node) {
  const known = cachedMember(memberCache.get(node), Date.now());
  if (known !== undefined) return known;
  const yes = await members(env).has(node);
  memberCache.set(node, { at: Date.now(), yes });
  return yes;
}

function cors(env, request) {
  const origin = request.headers.get("origin") || "";
  const allowed = (env.SITE_ORIGINS || "").split(",").map((s) => s.trim()).filter(Boolean);
  return allowed.includes(origin)
    ? { "access-control-allow-origin": origin, "access-control-allow-methods": "POST", "access-control-allow-headers": "content-type, authorization", vary: "origin" }
    : {};
}

async function join(request, env) {
  const headers = cors(env, request);
  if (request.method === "OPTIONS") return new Response(null, { status: 204, headers });
  if (request.method !== "POST") return json({ error: "POST" }, 405, headers);
  const token = (request.headers.get("authorization") || "").replace(/^Bearer\s+/i, "");
  let body;
  try {
    const text = await readCapped(request, MAX_RPC_BODY_BYTES);
    if (text === null) return json({ error: `a request is at most ${MAX_RPC_BODY_BYTES} bytes` }, 413, headers);
    body = JSON.parse(text);
  } catch {
    return json({ error: "a JSON body with the node's address" }, 400, headers);
  }
  const node = (typeof body?.node === "string" ? body.node : "").toLowerCase();
  if (!/^0x[0-9a-f]{40}$/.test(node)) return json({ error: "a node address" }, 400, headers);
  const who = await privyUser(token, await jwks(env), env.PRIVY_APP_ID, Math.floor(Date.now() / 1000));
  if (!who.user) return json({ error: who.why }, 401, headers);
  const done = await members(env).join(node, who.user, Math.floor(Date.now() / 1000));
  if (!done.ok) return json({ error: done.why }, 403, headers);
  memberCache.set(node, { at: Date.now(), yes: true });
  return json({ member: node }, 200, headers);
}

/** The request's body as text, or null when it is longer than `limit` bytes. */
async function readCapped(request, limit) {
  if (Number(request.headers.get("content-length") || 0) > limit) return null;
  if (!request.body) return "";
  const reader = request.body.getReader();
  const chunks = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > limit) {
      await reader.cancel();
      return null;
    }
    chunks.push(value);
  }
  const all = new Uint8Array(size);
  let at = 0;
  for (const c of chunks) {
    all.set(c, at);
    at += c.byteLength;
  }
  return new TextDecoder().decode(all);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** What a request costs the provider, for a live tail (nothing is stored: wrangler.jsonc keeps observability off): each
 *  method and how many of it, an `eth_call` with the contract function it asks. Never a node, a pass or an account. */
export function spendLine(payload) {
  const n = new Map();
  for (const c of Array.isArray(payload) ? payload : [payload]) {
    const tx = c?.method === "eth_call" ? c.params?.[0] : null;
    const name = tx ? `eth_call:${String(tx.to).slice(0, 10)}:${String(tx.data ?? tx.input).slice(0, 10)}` : String(c?.method);
    n.set(name, (n.get(name) || 0) + 1);
  }
  return `spend ${JSON.stringify(Object.fromEntries(n))}`;
}

/** Posts a JSON-RPC payload to `upstream`. For read-only requests without a stale fallback, absorbs brief HTTP 429
 *  bursts with bounded jittered retries (preventing node-side 10x retry storms and 50x `by_hash` batch fallbacks). */
async function postUpstream(upstream, payload, { retry429 = false } = {}) {
  console.log(spendLine(payload));
  const attempts = retry429 ? 3 : 1;
  let last = null;
  for (let i = 0; i < attempts; i++) {
    if (i > 0) {
      const ra = last?.headers?.get?.("retry-after");
      const raSec = ra && /^\d+$/.test(ra.trim()) ? Number(ra.trim()) * 1000 : null;
      const base = 300 * (1 << (i - 1));
      const waitMs = raSec ? Math.min(2000, raSec) : Math.round(base * (0.5 + 0.5 * Math.random()));
      await sleep(waitMs);
    }
    last = await fetch(upstream, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(payload),
    });
    if (last.status !== 429 || i === attempts - 1) return last;
    await last.arrayBuffer().catch(() => {});
  }
  return last;
}

/** Cross-populates the immutable numbered block header cache when `eth_getBlockByNumber("finalized"|"safe"|"latest", false)` returns a header. */
async function crossCacheBlockHeader(network, call, result, ctx, cacheOrigin) {
  if (!call || call.method !== "eth_getBlockByNumber" || !Array.isArray(call.params) || call.params.length < 2) return;
  const tag = typeof call.params[0] === "string" ? call.params[0].toLowerCase() : "";
  if (tag !== "finalized" && tag !== "safe" && tag !== "latest") return;
  if (call.params[1] !== false) return;
  if (!result || typeof result !== "object" || typeof result.number !== "string" || !/^0x[0-9a-fA-F]+$/.test(result.number)) return;
  const numCall = { method: "eth_getBlockByNumber", params: [result.number.toLowerCase(), false] };
  const numKey = cacheKey(network, numCall);
  const numPolicy = tag === "finalized"
    ? { ttlMs: 3_600_000, staleMs: 86_400_000, mutable: false, cacheableResult: (r) => r != null && typeof r === "object", ttlMsForResult: () => 3_600_000 }
    : cachePolicy(numCall, rpcCache.knownHead(network));
  if (numPolicy) await rpcCache.set(numKey, network, result, numPolicy, ctx, cacheOrigin);
}

async function relay(request, env, ctx, network, pass) {
  const net = NETWORKS[network];
  if (!net) return rpcError(null, -32601, `no network ${network}: arc-mainnet or arc-testnet`, 404);
  if (request.method !== "POST") return rpcError(null, -32600, "JSON-RPC is POSTed", 405);
  const p = readPass(network, pass, Math.floor(Date.now() / 1000));
  if (!p.node) return rpcError(null, -32001, `not a member's pass: ${p.why}`, 401);
  if (!(await isMember(env, p.node))) return rpcError(null, -32001, "this node isn't a member: its owner signs in with Privy on unbrowse.ai first", 403);
  const upstream = upstreamUrl(network, env);
  if (!upstream) return rpcError(null, -32603, `no upstream configured for ${network}`, 503);
  // One unit before the body is read, so a request that never parses still costs one; the batch's other calls after.
  if (env.PER_NODE && !(await withinRate(env.PER_NODE, p.node, [null]))) return rpcError(null, -32005, "rate limit exceeded", 429);
  const read = await readRpcBody(request);
  if (!("body" in read)) {
    return read.status === 413
      ? rpcError(null, -32600, `a request is at most ${MAX_RPC_BODY_BYTES} bytes`, 413)
      : rpcError(null, -32700, "parse error", 400);
  }
  const body = read.body;
  const calls = Array.isArray(body) ? body : [body];
  if (calls.length === 0 || calls.length > MAX_BATCH) return rpcError(null, -32600, `1 to ${MAX_BATCH} calls a request`, 400);
  if (env.PER_NODE && !(await withinRate(env.PER_NODE, p.node, calls.slice(1)))) return rpcError(null, -32005, "rate limit exceeded", 429);
  for (const c of calls) {
    const why = refusal(c);
    if (why) return rpcError(c && c.id, -32601, why);
  }
  // Its gas, once a network, only for valid accepted calls and beside the call rather than before it.
  if (env.GAS_KEY && !gassed.has(`${p.node}/${network}`)) {
    gassed.add(`${p.node}/${network}`);
    ctx.waitUntil(members(env).gas(p.node, network, net.chainId, upstream).catch(() => gassed.delete(`${p.node}/${network}`)));
  }
  const cacheOrigin = new URL(request.url).origin;
  const hasWrite = calls.some((c) => c.method === "eth_sendRawTransaction");
  const bypassMutable = hasWrite || rpcCache.hasRecentWrite(p.node, network);
  const knownHead = rpcCache.knownHead(network);

  if (!Array.isArray(body)) {
    const result = staticAnswer(network, body);
    if (result !== null) return json({ jsonrpc: "2.0", id: body.id ?? null, result }, 200, { "x-rpc-cache": "hit" });

    const policy = cachePolicy(body, knownHead);
    if (!policy) {
      const isTxSend = body.method === "eth_sendRawTransaction";
      const up = await postUpstream(upstream, body, { retry429: !isTxSend });
      if (isTxSend && up.ok) {
        const text = await up.text();
        try {
          const parsed = JSON.parse(text);
          if (parsed && !parsed.error && parsed.result) rpcCache.noteWrite(p.node, network);
        } catch {}
        return new Response(text, { status: up.status, headers: { "content-type": "application/json", "cache-control": "no-store", "x-rpc-cache": "bypass" } });
      }
      return new Response(up.body, { status: up.status, headers: { "content-type": "application/json", "cache-control": "no-store", "x-rpc-cache": "bypass" } });
    }

    const key = cacheKey(network, body);
    const shouldBypass = policy.mutable && bypassMutable;
    let staleResult;
    let hasStale = false;
    if (!shouldBypass) {
      const cached = await rpcCache.get(key, network, cacheOrigin);
      if (cached.state === "fresh") {
        return json({ jsonrpc: "2.0", id: body.id ?? null, result: cached.result }, 200, { "x-rpc-cache": "hit" });
      }
      if (cached.state === "stale") {
        staleResult = cached.result;
        hasStale = true;
      }
    }

    const fetchSingle = async () => {
      try {
        // When we already hold a stale fallback, fail fast on 429 so we serve stale instantly with 0 extra upstream load.
        const up = await postUpstream(
          upstream,
          { jsonrpc: "2.0", id: 1, method: body.method, params: body.params ?? [] },
          { retry429: !hasStale },
        );
        const text = await up.text();
        if (up.ok) {
          let parsed = null;
          try {
            parsed = JSON.parse(text);
          } catch {
            parsed = null;
          }
          if (parsed && !parsed.error && Object.prototype.hasOwnProperty.call(parsed, "result")) {
            rpcCache.noteHead(network, body.method, parsed.result);
            await rpcCache.set(key, network, parsed.result, policy, ctx, cacheOrigin);
            await crossCacheBlockHeader(network, body, parsed.result, ctx, cacheOrigin);
            return { ok: true, status: up.status, parsed };
          }
          return { ok: true, status: up.status, parsed, raw: text };
        }
        return { ok: false, status: up.status, raw: text };
      } catch (e) {
        return { ok: false, status: 502, error: e };
      }
    };

    const fetched = shouldBypass ? await fetchSingle() : await rpcCache.coalesce(key, fetchSingle);
    if (fetched.ok && fetched.parsed) {
      const reply = { ...fetched.parsed, id: body.id ?? null };
      return json(reply, fetched.status, { "x-rpc-cache": shouldBypass ? "bypass" : "miss" });
    }
    if (!fetched.ok && (fetched.status === 429 || fetched.status >= 500) && hasStale) {
      return json({ jsonrpc: "2.0", id: body.id ?? null, result: staleResult }, 200, { "x-rpc-cache": "stale" });
    }
    if (fetched.error) {
      return rpcError(body.id ?? null, -32603, "upstream RPC unreachable", 502);
    }
    return new Response(fetched.raw ?? "", {
      status: fetched.status,
      headers: { "content-type": "application/json", "cache-control": "no-store", "x-rpc-cache": shouldBypass ? "bypass" : "miss" },
    });
  }

  // Batch: resolve static and cached calls locally, deduplicate identical cacheable misses, and forward only misses.
  const out = new Array(calls.length);
  const meta = new Array(calls.length);
  let hitCount = 0;

  await Promise.all(
    calls.map(async (c, i) => {
      const staticRes = staticAnswer(network, c);
      if (staticRes !== null) {
        out[i] = { jsonrpc: "2.0", id: c.id ?? null, result: staticRes };
        hitCount++;
        return;
      }
      const policy = cachePolicy(c, knownHead);
      if (!policy) {
        meta[i] = { call: c, policy: null, key: null, shouldBypass: true, hasStale: false };
        return;
      }
      const key = cacheKey(network, c);
      const shouldBypass = policy.mutable && bypassMutable;
      if (!shouldBypass) {
        const cached = await rpcCache.get(key, network, cacheOrigin);
        if (cached.state === "fresh") {
          out[i] = { jsonrpc: "2.0", id: c.id ?? null, result: cached.result };
          hitCount++;
          return;
        }
        if (cached.state === "stale") {
          meta[i] = { call: c, policy, key, shouldBypass: false, hasStale: true, staleResult: cached.result };
          return;
        }
      }
      meta[i] = { call: c, policy, key, shouldBypass, hasStale: false };
    }),
  );

  // Block headers no cache here has come from the one store every node shares; what it hasn't is asked for below.
  const wanted = calls.flatMap((c, i) => (meta[i] && c.method === "eth_getBlockByNumber" && /^0x[0-9a-f]+$/.test(c.params?.[0]) && c.params[1] === false ? [i] : []));
  if (wanted.length) {
    const shared = env.MEMBERS.get(env.MEMBERS.idFromName(`headers:${network}`));
    const headers = await Promise.resolve().then(() => shared.headers(network, wanted.map((i) => calls[i].params[0]))).catch(() => []);
    await Promise.all(
      wanted.map(async (i, k) => {
        if (!headers[k]) return;
        out[i] = { jsonrpc: "2.0", id: calls[i].id ?? null, result: headers[k] };
        rpcCache.noteHead(network, calls[i].method, headers[k]);
        await rpcCache.set(meta[i].key, network, headers[k], meta[i].policy, ctx, cacheOrigin);
        meta[i] = undefined;
        hitCount++;
      }),
    );
  }

  // Deduplicate identical cacheable misses within the same batch; preserve caller IDs unless duplicated/missing.
  const forward = [];
  const forwardGroups = [];
  const dedupIdx = new Map();
  const usedIds = new Set();
  let nextSynth = 0;
  for (let i = 0; i < calls.length; i++) {
    const m = meta[i];
    if (!m) continue;
    if (m.key && !m.shouldBypass && dedupIdx.has(m.key)) {
      forwardGroups[dedupIdx.get(m.key)].indices.push(i);
      continue;
    }
    let forwardId = m.call.id;
    if (forwardId === undefined || forwardId === null || usedIds.has(forwardId)) {
      while (usedIds.has(`_s${nextSynth}`)) nextSynth++;
      forwardId = `_s${nextSynth++}`;
    }
    usedIds.add(forwardId);
    const groupIdx = forward.length;
    forward.push({ jsonrpc: "2.0", id: forwardId, method: m.call.method, params: m.call.params ?? [] });
    forwardGroups.push({ synthId: forwardId, meta: m, indices: [i] });
    if (m.key && !m.shouldBypass) dedupIdx.set(m.key, groupIdx);
  }

  if (forward.length === 0) return json(out, 200, { "x-rpc-cache": "hit" });

  const canFallbackAll = forwardGroups.every((g) => g.meta.hasStale);
  let up;
  try {
    up = await postUpstream(upstream, forward, { retry429: !hasWrite && !canFallbackAll });
  } catch {
    up = null;
  }

  if (!up || !up.ok) {
    const status = up ? up.status : 502;
    if ((status === 429 || status >= 500) && canFallbackAll) {
      for (const g of forwardGroups) {
        for (const idx of g.indices) {
          out[idx] = { jsonrpc: "2.0", id: calls[idx].id ?? null, result: g.meta.staleResult };
        }
      }
      return json(out, 200, { "x-rpc-cache": "stale" });
    }
    if (!up) return rpcError(null, -32603, "upstream RPC unreachable", 502);
    return new Response(up.body, { status: up.status, headers: { "content-type": "application/json", "cache-control": "no-store", "x-rpc-cache": hitCount > 0 ? "partial" : "miss" } });
  }

  const upBody = await up.json();
  if (!Array.isArray(upBody)) return json(upBody, up.status, { "x-rpc-cache": hitCount > 0 ? "partial" : "miss" });

  const byId = new Map();
  for (const item of upBody) {
    if (item && typeof item === "object" && Object.prototype.hasOwnProperty.call(item, "id")) {
      byId.set(item.id, item);
    }
  }

  for (let j = 0; j < forwardGroups.length; j++) {
    const g = forwardGroups[j];
    const ans = byId.has(g.synthId) ? byId.get(g.synthId) : upBody[j];
    if (ans && !ans.error && Object.prototype.hasOwnProperty.call(ans, "result")) {
      if (g.meta.call.method === "eth_sendRawTransaction") rpcCache.noteWrite(p.node, network);
      rpcCache.noteHead(network, g.meta.call.method, ans.result);
      if (g.meta.policy && g.meta.key) {
        await rpcCache.set(g.meta.key, network, ans.result, g.meta.policy, ctx, cacheOrigin);
        await crossCacheBlockHeader(network, g.meta.call, ans.result, ctx, cacheOrigin);
      }
    }
    for (const idx of g.indices) {
      out[idx] = ans && typeof ans === "object" ? { ...ans, id: calls[idx].id ?? null } : ans;
    }
  }

  const cacheHeader = hitCount > 0 ? "partial" : bypassMutable ? "bypass" : "miss";
  return json(out, 200, { "x-rpc-cache": cacheHeader });
}

/** A captcha task (`createTask`) or its answer (`getTaskResult`), relayed to the solver Unbrowse pays for with Unbrowse's
 *  key. A member node's task is counted against its day. A caller with no member pass is served free by default — its IP is
 *  the account, rate-limited and capped like any other — and only charged per task over x402 when the gateway sets
 *  `CAPTCHA_CHARGE`. A paid task's payer is its account (`x402:<payer>`), and the task it paid for is read back by that
 *  same name, so polling it costs nothing more. A task for a wall 2captcha does not take (DataDome's slider, Cloudflare's
 *  interstitial) is relayed to CapSolver instead, with the gateway's CapSolver key and the node's own proxy and UA, because
 *  its answer is a cookie bound to the IP that solved it. Refusals are said in the solver's own shape (`errorId`,
 *  `errorCode`), which the node reads. */
async function solve(request, env, network, pass, call) {
  const no = (code, why, status) => json(solverError(code, why), status);
  if (!NETWORKS[network]) return no("ERROR_NO_NETWORK", `no network ${network}: arc-mainnet or arc-testnet`, 404);
  if (request.method !== "POST") return no("ERROR_METHOD", "a task is POSTed", 405);
  if (!env.SOLVER_KEY && !env.CAPSOLVER_API_KEY) return no("ERROR_NO_SOLVER", "this gateway has no captcha solver", 503);
  const nowS = Math.floor(Date.now() / 1000);
  const p = readPass(network, pass, nowS);
  if (Number(request.headers.get("content-length") || 0) > MAX_BODY_BYTES) return no("ERROR_TOO_BIG", `a task is at most ${MAX_BODY_BYTES} bytes`, 413);
  // The task is read before any payment is taken: one this gateway can't relay never burns a signed authorization.
  let body;
  try {
    const text = await request.text();
    if (text.length > MAX_BODY_BYTES) return no("ERROR_TOO_BIG", `a task is at most ${MAX_BODY_BYTES} bytes`, 413);
    body = JSON.parse(text);
  } catch {
    return no("ERROR_BAD_PARAMETERS", "a JSON body", 400);
  }
  // Which solver the task is for, decided by the task itself: a wall 2captcha does not take (DataDome's slider,
  // Cloudflare's interstitial) goes to CapSolver first, everything else goes to 2captcha first. On createTask,
  // translatable tasks (DatadomeSliderTask -> 2captcha; proxyless token tasks -> CapSolver) fail over transparently
  // when the primary key is absent, unreachable, or returns a vendor error.
  let vendor;
  let attempts = [];
  if (call === "createTask") {
    const why = taskRefusal(body);
    if (why) return no("ERROR_BAD_PARAMETERS", why, 400);
    vendor = vendorOf(body);
    const primaryKey = vendor === "capsolver" ? env.CAPSOLVER_API_KEY : env.SOLVER_KEY;
    if (primaryKey) attempts.push({ vendor, key: primaryKey, task: body.task, failover: false });
    const fb = fallbackFor(body);
    if (fb) {
      const fbKey = fb.vendor === "capsolver" ? env.CAPSOLVER_API_KEY : env.SOLVER_KEY;
      if (fbKey) attempts.push({ vendor: fb.vendor, key: fbKey, task: fb.task, failover: true });
    }
    if (attempts.length === 0) {
      return no("ERROR_NO_SOLVER", vendor === "capsolver" ? "this gateway has no CapSolver key" : "this gateway has no captcha solver", 503);
    }
  } else {
    const id = taskIdOf(body);
    if (!id) return no("ERROR_WRONG_ID_FORMAT", "a getTaskResult body names its taskId", 400);
    vendor = vendorOfId(id);
    if (!vendor) return no("ERROR_WRONG_ID_FORMAT", "a getTaskResult body names its taskId", 400);
    const key = vendor === "capsolver" ? env.CAPSOLVER_API_KEY : env.SOLVER_KEY;
    if (!key) return no("ERROR_NO_SOLVER", vendor === "capsolver" ? "this gateway has no CapSolver key" : "this gateway has no captcha solver", 503);
    attempts.push({ vendor, key, task: null, failover: false });
  }
  const list = members(env);
  // The account a caller with no member pass is held to: the address it pays from when the gateway charges, and its
  // IP when it doesn't. Free and paid tasks are read back by the same name, so polling costs nothing more.
  const anon = `free:${request.headers.get("cf-connecting-ip") || "anon"}`;
  let who = p.node;
  let payment = null;
  if (who) {
    if (!(await isMember(env, who))) return no("ERROR_NOT_A_MEMBER", "this node isn't a member: its owner signs in with Privy on unbrowse.ai first", 403);
    if (env.PER_NODE && !(await withinRate(env.PER_NODE, who, [null]))) return no("ERROR_RATE", "rate limit exceeded", 429);
  } else if (call === "getTaskResult") {
    // Polling a task this gateway started for the caller: one it paid for (x402), or a free one from this same caller.
    const owner = await list.ownerOfTask(taskIdOf(body));
    if (!owner || !(owner.startsWith("x402:") || owner === anon)) return no("ERROR_NOT_A_MEMBER", "not a member's pass, and not a task this gateway started for you", 401);
    who = owner;
  } else if (env.CAPTCHA_CHARGE === "1") {
    // No member pass and the gateway is charging: the task is paid for, per task, over x402. No account is tied to the caller.
    const rawPayment = readPaymentHeader(request);
    if (!rawPayment) return paymentRequiredResponse(request.url, env);
    const cfg = x402Config(env);
    if (!cfg.facilitator) return no("ERROR_NO_FACILITATOR", "no x402 facilitator is configured (X402_FACILITATOR_URL) and no member pass was given", 503);
    const checked = await verifyPaymentHeader(rawPayment, env, nowS);
    if (!checked.ok) return paymentRequiredResponse(request.url, env, checked.why);
    const { network: paidOn, payer, nonce, amount } = checked.payment;
    if (env.PER_NODE && !(await withinRate(env.PER_NODE, `x402:${payer}`, [null]))) return no("ERROR_RATE", "rate limit exceeded", 429);
    const held = await list.reservePayment(paidOn, payer, nonce, amount, nowS);
    if (!held.ok) return no("ERROR_PAID_TWICE", `payment nonce already ${held.status}`, 409);
    payment = { cfg, checked, paidOn, payer, nonce };
    who = `x402:${payer}`;
  } else {
    // No member pass and the gateway is not charging: the captcha is free for everyone, for now. The caller's IP is
    // its account, rate-limited and capped like any other, so a free task is still counted and read back by name.
    if (env.PER_NODE && !(await withinRate(env.PER_NODE, anon, [null]))) return no("ERROR_RATE", "rate limit exceeded", 429);
    who = anon;
  }
  let slot = null;
  if (call === "createTask") {
    const held = await list.reserveTask(who, day(Date.now()), who);
    if (!held.slot) {
      if (payment) await list.finalizePayment(payment.paidOn, payment.payer, payment.nonce, "release");
      return no("ERROR_DAILY_CAP", held.why, 429);
    }
    slot = held.slot;
  } else if (!(await list.ownsTask(who, taskIdOf(body)))) {
    return no("ERROR_NO_SUCH_CAPCHA_ID", "not a task this node started", 404);
  }
  let answer = null;
  let usedVendor = attempts[0].vendor;
  let didFailover = false;
  let lastError = null;
  for (let i = 0; i < attempts.length; i++) {
    const att = attempts[i];
    const reqBody = call === "createTask" ? { clientKey: att.key, task: att.task } : forSolver(call, body, att.key);
    try {
      const up = await fetch(`${att.vendor === "capsolver" ? CAPSOLVER : SOLVER}/${call}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(reqBody),
      });
      const parsed = await up.json();
      answer = parsed;
      usedVendor = att.vendor;
      didFailover = att.failover;
      lastError = null;
      if (call !== "createTask" || !shouldFailover(up.status, parsed) || i === attempts.length - 1) {
        break;
      }
    } catch (e) {
      lastError = e;
      if (call !== "createTask" || i === attempts.length - 1) {
        if (!answer) {
          if (slot) await list.settleTask(slot, null);
          if (payment) await list.finalizePayment(payment.paidOn, payment.payer, payment.nonce, "release");
          return no("ERROR_SOLVER_UNREACHED", `the solver didn't answer: ${String(e.message || e)}`, 502);
        }
        break;
      }
    }
  }
  if (!answer) {
    if (slot) await list.settleTask(slot, null);
    if (payment) await list.finalizePayment(payment.paidOn, payment.payer, payment.nonce, "release");
    return no("ERROR_SOLVER_UNREACHED", `the solver didn't answer: ${String(lastError?.message || lastError || "unknown")}`, 502);
  }
  // A CapSolver task id comes back prefixed `cs-`, so the answer routes back to the right solver and the node cannot
  // confuse it with a 2captcha task.
  if (usedVendor === "capsolver" && call === "createTask" && answer && answer.errorId === 0 && answer.taskId != null) {
    answer = { ...answer, taskId: csId(String(answer.taskId)) };
  }
  if (slot) await list.settleTask(slot, answer && answer.errorId === 0 && answer.taskId != null ? String(answer.taskId) : null);
  const solverHeaders = { "x-solver-vendor": usedVendor, ...(didFailover ? { "x-solver-failover": "1" } : {}) };
  if (!payment) return json(answer, 200, solverHeaders);
  // The task is started: the payment is settled against the facilitator, and its receipt rides the answer. A settlement
  // that does not succeed keeps the nonce locked rather than releasing it for a replay.
  const fetchImpl = typeof env.X402_FETCH === "function" ? env.X402_FETCH : fetch;
  let settled;
  try {
    settled = await callFacilitator(payment.cfg.facilitator, "settle", payment.checked.payload, payment.checked.requirement, fetchImpl);
  } catch {
    await list.finalizePayment(payment.paidOn, payment.payer, payment.nonce, "uncertain", null);
    return json(answer, 200, { ...solverHeaders, "payment-response": "settlement-unknown" });
  }
  if (!settled.ok || !settled.body?.success) {
    await list.finalizePayment(payment.paidOn, payment.payer, payment.nonce, "release");
    return paymentRequiredResponse(request.url, env, settled.body?.errorReason || "payment settlement failed");
  }
  const tx = settled.body.transaction ? String(settled.body.transaction) : null;
  await list.finalizePayment(payment.paidOn, payment.payer, payment.nonce, "settled", tx);
  const receipt = encodePaymentResponse({ success: true, network: payment.paidOn, transaction: tx, payer: payment.payer, amount: payment.checked.payment.amount });
  return json(answer, 200, { ...solverHeaders, "payment-response": receipt, "x-payment-response": receipt });
}

async function decide(request, env, pass) {
  if (request.method !== "POST") return json({ error: "a System One request is POSTed" }, 405);
  let caller = `free:${request.headers.get("cf-connecting-ip") || "anon"}`;
  if (pass !== undefined) {
    const proof = readPass(CLEF_SCOPE, pass, Math.floor(Date.now() / 1000));
    if (!proof.node) return json({ error: `not a member's pass: ${proof.why}` }, 401);
    if (await isMember(env, proof.node)) caller = proof.node;
  }
  if (env.PER_NODE && !(await withinRate(env.PER_NODE, caller, [null]))) {
    return json({ error: "rate limit exceeded" }, 429);
  }
  const result = await readClefInput(request);
  if (!result.input) return json({ error: result.error || "expected a bounded Clef System One request" }, result.status);
  try {
    return json(await answerClef(env.AI, result));
  } catch (e) {
    return json({ error: clefRefusal(e) }, 502);
  }
}

/** The gateway's residential exit, handed to a member node that has none of its own (`src/exit.js`): the node walks
 *  and solves through it, because a wall's cookie belongs to the IP and UA that earned it. Members only — the exit is
 *  Unbrowse's own account, and a caller with no pass could sell it — and counted against the same per-node limit. */
async function handOut(request, env, network, pass) {
  if (!NETWORKS[network]) return json({ error: `no network ${network}: arc-mainnet or arc-testnet` }, 404);
  if (request.method !== "GET") return json({ error: "the exit is a GET" }, 405);
  const nowS = Math.floor(Date.now() / 1000);
  const p = readPass(network, pass, nowS);
  if (!p.node) return json({ error: p.why || "a member's pass" }, 401);
  if (!(await isMember(env, p.node))) return json({ error: "this node isn't a member: its owner signs in with Privy on unbrowse.ai first" }, 403);
  if (env.PER_NODE && !(await withinRate(env.PER_NODE, p.node, [null]))) return json({ error: "rate limit exceeded" }, 429);
  const said = answer(env, nowS);
  if (!said) return json({ error: "this gateway has no residential exit" }, 503);
  return json(said, 200, { "cache-control": "private, max-age=300" });
}

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    const parts = url.pathname.split("/").filter(Boolean);
    if (parts.length === 1 && parts[0] === "members") return join(request, env);
    if (parts.length === 3 && parts[0] === CLEF_SCOPE && parts[1] === "v1" && parts[2] === "systemone") {
      return decide(request, env);
    }
    if (parts.length === 4 && parts[0] === CLEF_SCOPE && parts[2] === "v1" && parts[3] === "systemone") {
      return decide(request, env, parts[1]);
    }
    if (parts.length === 2) return relay(request, env, ctx, parts[0], parts[1]);
    if (parts.length === 3 && parts[2] === "proxy") return handOut(request, env, parts[0], parts[1]);
    if (parts.length === 3 && CALLS.has(parts[2])) return solve(request, env, parts[0], parts[1], parts[2]);
    if (parts.length === 0) return new Response("Arc JSON-RPC, and a captcha solver, for Unbrowse nodes whose owners signed in on unbrowse.ai.\n", { headers: { "content-type": "text/plain" } });
    return json({ error: "not found" }, 404);
  },
};
