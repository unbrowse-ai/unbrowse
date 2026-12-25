import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { secp256k1 } from "@noble/curves/secp256k1";
import { keccak_256 } from "@noble/hashes/sha3";
import { passMessage } from "../src/gate.js";
import {
  RpcCache,
  cacheKey,
  cachePolicy,
  canonicalize,
} from "../src/cache.js";

const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "cloudflare:workers") {
      return { url: "data:text/javascript,export class DurableObject {}", shortCircuit: true };
    }
    return nextResolve(specifier, context);
  },
});
const { default: worker, Members, resetRpcCache, spendLine } = await import("../src/worker.js");
hooks.deregister();

const hex = (b) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
function makeSigner() {
  const priv = secp256k1.utils.randomPrivateKey();
  const pub = secp256k1.getPublicKey(priv, false).slice(1);
  const addr = "0x" + hex(keccak_256(pub).slice(12));
  const signPass = (network) => {
    const exp = Math.floor(Date.now() / 1000) + 3600;
    const body = new TextEncoder().encode(passMessage(network, exp));
    const all = new Uint8Array([...new TextEncoder().encode(`\x19Ethereum Signed Message:\n${body.length}`), ...body]);
    const s = secp256k1.sign(keccak_256(all), priv);
    const sig = "0x" + hex(s.toCompactRawBytes()) + (27 + s.recovery).toString(16);
    return `${addr}.${exp}.${sig}`;
  };
  return { addr, priv: "0x" + hex(priv), signPass };
}

function makeEnv(extra = {}) {
  return {
    RPC_URL_ARC_MAINNET: "https://example.arc-mainnet.quiknode.pro/test-token/",
    RPC_URL_ARC_TESTNET: "https://example.arc-testnet.quiknode.pro/test-token/",
    MEMBERS: {
      idFromName: () => "members",
      get: () => ({ has: async () => true }),
    },
    ...extra,
  };
}

function makeMockEdgeCache() {
  const store = new Map();
  return {
    store,
    gets: 0,
    puts: 0,
    async match(req) {
      this.gets++;
      const url = typeof req === "string" ? req : req.url;
      const entry = store.get(url);
      return entry ? entry.clone() : undefined;
    },
    async put(req, res) {
      this.puts++;
      const url = typeof req === "string" ? req : req.url;
      store.set(url, res.clone());
    },
  };
}

function makeMembersDO(env = {}) {
  const db = new DatabaseSync(":memory:");
  const sql = {
    exec(query, ...params) {
      const stmt = db.prepare(query);
      if (/^\s*SELECT/i.test(query)) {
        const rows = stmt.all(...params);
        return { toArray: () => rows, one: () => rows[0] };
      }
      stmt.run(...params);
      return { toArray: () => [], one: () => undefined };
    },
  };
  const ctx = {
    storage: { sql },
    blockConcurrencyWhile: (fn) => fn(),
  };
  const doInst = new Members(ctx, env);
  doInst.ctx = ctx;
  doInst.env = env;
  return doInst;
}

test("canonicalize and cacheKey normalize hex casing, object key order, and default latest block tags", () => {
  assert.deepEqual(
    canonicalize({ b: "0xAbCd", a: ["0xFF", { z: 1, a: "0x0A" }] }),
    { a: ["0xff", { a: "0x0a", z: 1 }], b: "0xabcd" },
  );

  const k1 = cacheKey("arc-mainnet", {
    method: "eth_call",
    params: [{ to: "0xAbCdEf0123456789012345678901234567890123", data: "0x70a08231" }],
  });
  const k2 = cacheKey("arc-mainnet", {
    method: "eth_call",
    params: [{ data: "0x70A08231", to: "0xabcdef0123456789012345678901234567890123" }, "latest"],
  });
  assert.equal(k1, k2, "omitted latest tag, mixed hex case, and key order must share one key");

  const kTest = cacheKey("arc-testnet", {
    method: "eth_call",
    params: [{ to: "0xabcdef0123456789012345678901234567890123", data: "0x70a08231" }, "latest"],
  });
  assert.notEqual(k1, kTest, "different networks must never collide");

  const b1 = cacheKey("arc-mainnet", { method: "eth_getBalance", params: ["0xABCD"] });
  const b2 = cacheKey("arc-mainnet", { method: "eth_getBalance", params: ["0xabcd", "latest"] });
  assert.equal(b1, b2);
});

test("cachePolicy assigns safe TTLs across all relayed RPC methods and excludes writes/pending/null receipts", () => {
  assert.equal(cachePolicy({ method: "eth_sendRawTransaction", params: ["0x00"] }), null);
  assert.equal(cachePolicy({ method: "eth_getTransactionCount", params: ["0xabc", "pending"] }), null);
  assert.equal(cachePolicy({ method: "eth_estimateGas", params: [{}] }), null);
  assert.equal(cachePolicy({ method: "eth_getBalance", params: ["0xabc", "pending"] }), null);
  assert.equal(cachePolicy({ method: "eth_call", params: [{ to: "0xabc" }, "pending"] }), null);
  assert.equal(cachePolicy({ method: "eth_getBlockByNumber", params: ["pending", false] }), null);
  assert.equal(cachePolicy({ method: "eth_getBlockReceipts", params: ["latest"] }), null);

  const balLatest = cachePolicy({ method: "eth_getBalance", params: ["0xabc", "latest"] });
  assert.ok(balLatest && balLatest.ttlMs >= 15_000 && balLatest.mutable === true);

  const balHist = cachePolicy({ method: "eth_getBalance", params: ["0xabc", "0x100"] });
  assert.ok(balHist && balHist.ttlMs >= 60_000 && balHist.mutable === false);

  const finBlock = cachePolicy({ method: "eth_getBlockByNumber", params: ["finalized", false] });
  assert.ok(finBlock && finBlock.ttlMs >= 10_000 && finBlock.mutable === true);
  assert.equal(finBlock.cacheableResult(null), false);
  assert.equal(finBlock.cacheableResult({ number: "0x1" }), true);

  const receipt = cachePolicy({ method: "eth_getTransactionReceipt", params: ["0x" + "aa".repeat(32)] });
  assert.ok(receipt && receipt.ttlMs >= 60_000);
  assert.equal(receipt.cacheableResult(null), false, "unmined null receipt must never be cached");
  assert.equal(receipt.cacheableResult({ transactionHash: "0x1", blockHash: null }), false, "receipt without blockHash must never be cached");
  assert.equal(receipt.cacheableResult({ transactionHash: "0x1", blockHash: "0x" + "bb".repeat(32) }), true);

  const code = cachePolicy({ method: "eth_getCode", params: ["0xabc", "latest"] });
  assert.ok(code && code.ttlMsForResult("0x6080") >= 60_000);
  assert.ok(code.ttlMsForResult("0x") <= 20_000, "empty code uses short TTL in case of fresh deploy");
});

test("relay caches repeated 1s wallet balance and eth_call polls across nodes and preserves caller ids", async () => {
  resetRpcCache();
  let upstreamCount = 0;
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    upstreamCount++;
    const parsed = JSON.parse(init.body);
    return Response.json({ jsonrpc: "2.0", id: parsed.id, result: "0xde0b6b3a7640000" });
  };
  try {
    const nodeA = makeSigner();
    const nodeB = makeSigner();
    const env = makeEnv();
    const ctx = { waitUntil: () => {} };

    const callBody = (id) => ({
      jsonrpc: "2.0",
      id,
      method: "eth_getBalance",
      params: [nodeA.addr, "latest"],
    });

    // Simulate 10 repeated 1s polls from nodeA + a poll from nodeB for the same public balance
    for (let i = 1; i <= 10; i++) {
      const r = await worker.fetch(
        new Request(`https://rpc.unbrowse.ai/arc-mainnet/${nodeA.signPass("arc-mainnet")}`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(callBody(i)),
        }),
        env,
        ctx,
      );
      assert.equal(r.status, 200);
      assert.deepEqual(await r.json(), { jsonrpc: "2.0", id: i, result: "0xde0b6b3a7640000" });
      assert.equal(r.headers.get("x-rpc-cache"), i === 1 ? "miss" : "hit");
    }

    const rB = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${nodeB.signPass("arc-mainnet")}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(callBody("node-b-id")),
      }),
      env,
      ctx,
    );
    assert.equal(rB.status, 200);
    assert.deepEqual(await rB.json(), { jsonrpc: "2.0", id: "node-b-id", result: "0xde0b6b3a7640000" });
    assert.equal(rB.headers.get("x-rpc-cache"), "hit");
    assert.equal(upstreamCount, 1, "11 identical balance polls should only hit upstream once");
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("in-flight coalescing collapses concurrent identical reads into one upstream request", async () => {
  resetRpcCache();
  let upstreamCount = 0;
  let releaseUpstream;
  const gate = new Promise((r) => {
    releaseUpstream = r;
  });
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    upstreamCount++;
    const parsed = JSON.parse(init.body);
    await gate;
    return Response.json({ jsonrpc: "2.0", id: parsed.id, result: { number: "0x1234", hash: "0x" + "ab".repeat(32) } });
  };
  try {
    const signer = makeSigner();
    const pass = signer.signPass("arc-mainnet");
    const env = makeEnv();
    const ctx = { waitUntil: () => {} };

    const promises = Array.from({ length: 8 }, (_, idx) =>
      worker.fetch(
        new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ jsonrpc: "2.0", id: idx + 1, method: "eth_getBlockByNumber", params: ["finalized", false] }),
        }),
        env,
        ctx,
      ),
    );
    // Let all 8 requests enter the coalescer before releasing upstream
    await new Promise((r) => setTimeout(r, 15));
    releaseUpstream();
    const responses = await Promise.all(promises);

    assert.equal(upstreamCount, 1, "8 concurrent finalized block reads must coalesce to 1 upstream call");
    for (let i = 0; i < responses.length; i++) {
      assert.equal(responses[i].status, 200);
      const body = await responses[i].json();
      assert.equal(body.id, i + 1, "each coalesced waiter gets its own JSON-RPC id");
      assert.equal(body.result.number, "0x1234");
    }
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("mixed batch serves static + cached locally, deduplicates misses, handles out-of-order upstream replies, and never caches uncached methods", async () => {
  resetRpcCache();
  const forwardedBatches = [];
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    const parsed = JSON.parse(init.body);
    forwardedBatches.push(parsed);
    if (!Array.isArray(parsed)) {
      return Response.json({ jsonrpc: "2.0", id: parsed.id, result: "0x55" });
    }
    // Return reversed order to verify ID-based matching
    return Response.json(
      [...parsed].reverse().map((c) => ({
        jsonrpc: "2.0",
        id: c.id,
        result: c.method === "eth_getTransactionCount" ? "0x7" : `res:${c.method}`,
      })),
    );
  };
  try {
    const signer = makeSigner();
    const pass = signer.signPass("arc-mainnet");
    const env = makeEnv();
    const ctx = { waitUntil: () => {} };

    // Warm eth_gasPrice first
    await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "eth_gasPrice", params: [] }),
      }),
      env,
      ctx,
    );
    assert.equal(forwardedBatches.length, 1);

    // Mixed batch: static + cached + 2 identical cacheable misses + uncacheable nonce
    const batch = [
      { jsonrpc: "2.0", id: "a", method: "eth_chainId", params: [] },
      { jsonrpc: "2.0", id: "b", method: "eth_gasPrice", params: [] },
      { jsonrpc: "2.0", id: "c", method: "eth_call", params: [{ to: "0x1111111111111111111111111111111111111111", data: "0x1234" }, "latest"] },
      { jsonrpc: "2.0", id: "d", method: "eth_call", params: [{ data: "0x1234", to: "0x1111111111111111111111111111111111111111" }] },
      { jsonrpc: "2.0", id: "e", method: "eth_getTransactionCount", params: [signer.addr, "pending"] },
    ];
    const r = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(batch),
      }),
      env,
      ctx,
    );
    assert.equal(r.status, 200);
    assert.equal(r.headers.get("x-rpc-cache"), "partial");
    assert.deepEqual(await r.json(), [
      { jsonrpc: "2.0", id: "a", result: "0x13b2" },
      { jsonrpc: "2.0", id: "b", result: "0x55" },
      { jsonrpc: "2.0", id: "c", result: "res:eth_call" },
      { jsonrpc: "2.0", id: "d", result: "res:eth_call" },
      { jsonrpc: "2.0", id: "e", result: "0x7" },
    ]);

    assert.equal(forwardedBatches.length, 2);
    assert.equal(forwardedBatches[1].length, 2, "only 1 deduplicated eth_call + 1 eth_getTransactionCount should go upstream");

    // Repeating just eth_call should now be a cache hit (no upstream fetch)
    const r2 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: "f", method: "eth_call", params: [{ to: "0x1111111111111111111111111111111111111111", data: "0x1234" }, "latest"] }),
      }),
      env,
      ctx,
    );
    assert.equal(r2.headers.get("x-rpc-cache"), "hit");
    assert.deepEqual(await r2.json(), { jsonrpc: "2.0", id: "f", result: "res:eth_call" });
    assert.equal(forwardedBatches.length, 2);
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("eth_sendRawTransaction bypasses mutable read cache for the writing node while keeping other nodes cached", async () => {
  resetRpcCache();
  let balanceCalls = 0;
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    const parsed = JSON.parse(init.body);
    if (parsed.method === "eth_getBalance") {
      balanceCalls++;
      return Response.json({ jsonrpc: "2.0", id: parsed.id, result: `0x${balanceCalls}` });
    }
    if (parsed.method === "eth_sendRawTransaction") {
      return Response.json({ jsonrpc: "2.0", id: parsed.id, result: "0x" + "cc".repeat(32) });
    }
    throw new Error(`unexpected ${parsed.method}`);
  };
  try {
    const writer = makeSigner();
    const reader = makeSigner();
    const env = makeEnv();
    const ctx = { waitUntil: () => {} };

    // 1. Prime balance cache
    const r1 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${writer.signPass("arc-mainnet")}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "eth_getBalance", params: [writer.addr, "latest"] }),
      }),
      env,
      ctx,
    );
    assert.deepEqual(await r1.json(), { jsonrpc: "2.0", id: 1, result: "0x1" });

    // 2. Writer submits a transaction
    const txRes = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${writer.signPass("arc-mainnet")}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 2, method: "eth_sendRawTransaction", params: ["0x02f8"] }),
      }),
      env,
      ctx,
    );
    assert.equal(txRes.status, 200);
    assert.equal(txRes.headers.get("x-rpc-cache"), "bypass");

    // 3. Writer immediately reads balance -> bypasses cache and gets fresh 0x2 (and updates cache!)
    const r2 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${writer.signPass("arc-mainnet")}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 3, method: "eth_getBalance", params: [writer.addr, "latest"] }),
      }),
      env,
      ctx,
    );
    assert.deepEqual(await r2.json(), { jsonrpc: "2.0", id: 3, result: "0x2" });
    assert.equal(r2.headers.get("x-rpc-cache"), "bypass");

    // 4. Another idle node reads the same balance -> hits the refreshed cache (0x2, no extra upstream call)
    const r3 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${reader.signPass("arc-mainnet")}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 4, method: "eth_getBalance", params: [writer.addr, "latest"] }),
      }),
      env,
      ctx,
    );
    assert.deepEqual(await r3.json(), { jsonrpc: "2.0", id: 4, result: "0x2" });
    assert.equal(r3.headers.get("x-rpc-cache"), "hit");
    assert.equal(balanceCalls, 2);
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("stale-on-429 serves recent cached value when upstream rate-limits instead of propagating 429 retry storms", async () => {
  let now = 1_000_000;
  const cache = new RpcCache({ now: () => now });
  const key = cacheKey("arc-mainnet", { method: "eth_getBalance", params: ["0xabc", "latest"] });
  const policy = cachePolicy({ method: "eth_getBalance", params: ["0xabc", "latest"] });

  // Store at t = 1_000_000 (ttl = 20s, stale = 180s)
  await cache.set(key, "arc-mainnet", "0x42", policy);

  // Within TTL -> fresh hit
  now += 15_000;
  const fresh = await cache.get(key, "arc-mainnet");
  assert.equal(fresh.state, "fresh");
  assert.equal(fresh.result, "0x42");

  // Past TTL (25s) but within stale window (180s) -> stale candidate available for 429 fallback
  now += 10_000;
  const stale = await cache.get(key, "arc-mainnet");
  assert.equal(stale.state, "stale");
  assert.equal(stale.result, "0x42");

  // Past stale window (190s) -> miss
  now += 170_000;
  const expired = await cache.get(key, "arc-mainnet");
  assert.equal(expired.state, "miss");
});

test("worker serves stale cached read when upstream returns 429 after fresh TTL expires, and never caches JSON-RPC errors", async () => {
  let now = 2_000_000;
  resetRpcCache({ now: () => now });
  let mode = "ok";
  let upstreamCount = 0;
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    upstreamCount++;
    const parsed = JSON.parse(init.body);
    if (mode === "429") {
      return Response.json({ jsonrpc: "2.0", id: parsed.id, error: { code: -32005, message: "rate limit exceeded" } }, { status: 429 });
    }
    if (mode === "rpc_error") {
      return Response.json({ jsonrpc: "2.0", id: parsed.id, error: { code: 3, message: "execution reverted" } }, { status: 200 });
    }
    return Response.json({ jsonrpc: "2.0", id: parsed.id, result: "0x999" });
  };
  try {
    const signer = makeSigner();
    const pass = signer.signPass("arc-mainnet");
    const env = makeEnv();
    const ctx = { waitUntil: () => {} };

    // 1. JSON-RPC error must NEVER be cached
    mode = "rpc_error";
    const errRes1 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "eth_call", params: [{ to: "0x2222222222222222222222222222222222222222", data: "0xabcd" }, "latest"] }),
      }),
      env,
      ctx,
    );
    assert.equal((await errRes1.json()).error.code, 3);
    const errRes2 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 2, method: "eth_call", params: [{ to: "0x2222222222222222222222222222222222222222", data: "0xabcd" }, "latest"] }),
      }),
      env,
      ctx,
    );
    assert.equal((await errRes2.json()).error.code, 3);
    assert.equal(upstreamCount, 2, "JSON-RPC errors must never be cached");

    // 2. Warm a valid eth_getBalance
    mode = "ok";
    const okRes = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 3, method: "eth_getBalance", params: [signer.addr, "latest"] }),
      }),
      env,
      ctx,
    );
    assert.deepEqual(await okRes.json(), { jsonrpc: "2.0", id: 3, result: "0x999" });

    // 3. Advance past fresh TTL (25s) and simulate upstream 429 -> returns stale 0x999 with 200 instead of 429!
    now += 25_000;
    mode = "429";
    const staleRes = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 4, method: "eth_getBalance", params: [signer.addr, "latest"] }),
      }),
      env,
      ctx,
    );
    assert.equal(staleRes.status, 200);
    assert.equal(staleRes.headers.get("x-rpc-cache"), "stale");
    assert.deepEqual(await staleRes.json(), { jsonrpc: "2.0", id: 4, result: "0x999" });
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("Tier-2 edge cache serves hits across cold isolates without calling upstream", async () => {
  const edgeCache = makeMockEdgeCache();
  let now = 3_000_000;
  const origFetch = globalThis.fetch;
  let upstreamCount = 0;
  globalThis.fetch = async (_url, init) => {
    upstreamCount++;
    const parsed = JSON.parse(init.body);
    return Response.json({ jsonrpc: "2.0", id: parsed.id, result: "0xabc123" });
  };
  try {
    const signer = makeSigner();
    const pass = signer.signPass("arc-mainnet");
    const env = makeEnv();
    const pending = [];
    const ctx = { waitUntil: (p) => pending.push(p) };

    // Isolate 1: miss -> calls upstream and populates edgeCache
    resetRpcCache({ now: () => now, edgeCache });
    const r1 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "eth_gasPrice", params: [] }),
      }),
      env,
      ctx,
    );
    await Promise.all(pending);
    assert.equal(r1.headers.get("x-rpc-cache"), "miss");
    assert.equal(upstreamCount, 1);
    assert.equal(edgeCache.puts, 1);
    const [storedUrl] = [...edgeCache.store.keys()];
    assert.ok(storedUrl.startsWith("https://rpc.unbrowse.ai/__rpc_cache/v1/arc-mainnet/"), `edge cache URL must stay on active zone custom domain, got ${storedUrl}`);

    // Isolate 2 (fresh in-memory cache, same edgeCache): must hit edgeCache with 0 upstream calls!
    now += 2_000;
    resetRpcCache({ now: () => now, edgeCache });
    const r2 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 2, method: "eth_gasPrice", params: [] }),
      }),
      env,
      ctx,
    );
    assert.equal(r2.status, 200);
    assert.equal(r2.headers.get("x-rpc-cache"), "hit");
    assert.deepEqual(await r2.json(), { jsonrpc: "2.0", id: 2, result: "0xabc123" });
    assert.equal(upstreamCount, 1, "cold isolate must hit Tier-2 edge cache without upstream fetch");
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("Members.gas holds further drips on a network when the gas wallet cannot pay, avoiding repeated failed sends", async () => {
  const upstreamMethods = [];
  const origFetch = globalThis.fetch;
  const gasKey = makeSigner().priv;
  globalThis.fetch = async (_url, init) => {
    const body = JSON.parse(init.body);
    upstreamMethods.push(body.method);
    if (body.method === "eth_getBalance") return Response.json({ jsonrpc: "2.0", id: 1, result: "0x0" });
    if (body.method === "eth_gasPrice") return Response.json({ jsonrpc: "2.0", id: 1, result: "0x5d21dba00" });
    throw new Error(`unexpected ${body.method}`);
  };
  try {
    const members = makeMembersDO({ GAS_KEY: gasKey });
    const node1 = "0x" + "11".repeat(20);
    const node2 = "0x" + "22".repeat(20);

    const r1 = await members.gas(node1, "arc-mainnet", 5042, "https://upstream.example/");
    assert.match(r1.why, /cannot pay|insufficient/i);
    assert.ok(!upstreamMethods.includes("eth_sendRawTransaction"), "unfunded gas wallet must not broadcast eth_sendRawTransaction");

    const callsAfterFirst = upstreamMethods.length;
    const r2 = await members.gas(node2, "arc-mainnet", 5042, "https://upstream.example/");
    assert.match(r2.why, /held|cannot pay|insufficient/i);
    assert.equal(upstreamMethods.length, callsAfterFirst, "second node on held network must make 0 upstream RPC calls during hold");
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("historical eth_getLogs windows and finalized numbered blocks receive long immutable TTLs", () => {
  const head = 36_893_634n;
  const histLog = cachePolicy({ method: "eth_getLogs", params: [{ fromBlock: "0x20ccc21", toBlock: "0x20cf330" }] }, head);
  assert.ok(histLog && histLog.ttlMs >= 3_600_000 && histLog.mutable === false, "finalized historical log window must be immutable");

  // Even without knownHead, a full 10,000-block backfill window gets a 15-minute TTL
  const fullWindow = cachePolicy({ method: "eth_getLogs", params: [{ fromBlock: "0x1", toBlock: "0x2710" }] }, null);
  assert.ok(fullWindow && fullWindow.ttlMs >= 900_000 && fullWindow.mutable === false);

  const histBlock = cachePolicy({ method: "eth_getBlockByNumber", params: ["0x20ccc21", false] }, head);
  assert.ok(histBlock && histBlock.ttlMs >= 3_600_000 && histBlock.mutable === false);
});

test("failed eth_sendRawTransaction (-32003) does not disable mutable read cache for unfunded nodes", async () => {
  resetRpcCache();
  let balCalls = 0;
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    const parsed = JSON.parse(init.body);
    if (parsed.method === "eth_getBalance") {
      balCalls++;
      return Response.json({ jsonrpc: "2.0", id: parsed.id, result: "0x10" });
    }
    if (parsed.method === "eth_sendRawTransaction") {
      return Response.json({ jsonrpc: "2.0", id: parsed.id, error: { code: -32003, message: "insufficient funds" } });
    }
    throw new Error(`unexpected ${parsed.method}`);
  };
  try {
    const signer = makeSigner();
    const env = makeEnv();
    const ctx = { waitUntil: () => {} };

    await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${signer.signPass("arc-mainnet")}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "eth_getBalance", params: [signer.addr, "latest"] }),
      }),
      env,
      ctx,
    );
    await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${signer.signPass("arc-mainnet")}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 2, method: "eth_sendRawTransaction", params: ["0x02f8"] }),
      }),
      env,
      ctx,
    );
    const r2 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${signer.signPass("arc-mainnet")}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 3, method: "eth_getBalance", params: [signer.addr, "latest"] }),
      }),
      env,
      ctx,
    );
    assert.equal(r2.headers.get("x-rpc-cache"), "hit", "failed tx send must not invalidate read cache");
    assert.equal(balCalls, 1);
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("brief upstream HTTP 429 on read-only batch is absorbed by retry, while eth_sendRawTransaction is never retried", async () => {
  resetRpcCache();
  let batchAttempts = 0;
  let sendAttempts = 0;
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    const parsed = JSON.parse(init.body);
    if (Array.isArray(parsed)) {
      batchAttempts++;
      if (batchAttempts === 1) return new Response("rate limited", { status: 429, headers: { "retry-after": "0" } });
      return Response.json(parsed.map((c) => ({ jsonrpc: "2.0", id: c.id, result: { number: c.params[0] } })));
    }
    if (parsed.method === "eth_sendRawTransaction") {
      sendAttempts++;
      return new Response("rate limited", { status: 429 });
    }
    throw new Error("unexpected");
  };
  try {
    const signer = makeSigner();
    const pass = signer.signPass("arc-mainnet");
    const env = makeEnv();
    const ctx = { waitUntil: () => {} };

    const r1 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify([
          { jsonrpc: "2.0", id: 1, method: "eth_getBlockByNumber", params: ["0x100", false] },
          { jsonrpc: "2.0", id: 2, method: "eth_getBlockByNumber", params: ["0x101", false] },
        ]),
      }),
      env,
      ctx,
    );
    assert.equal(r1.status, 200, "brief 429 on read-only batch should be absorbed");
    assert.equal(batchAttempts, 2);

    const r2 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 3, method: "eth_sendRawTransaction", params: ["0x02f8"] }),
      }),
      env,
      ctx,
    );
    assert.equal(r2.status, 429, "eth_sendRawTransaction must never be retried on 429");
    assert.equal(sendAttempts, 1);
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("eth_getBlockByNumber(finalized, false) cross-populates the numbered block header cache", async () => {
  resetRpcCache();
  const blockHex = "0x12345";
  const blockObj = { number: blockHex, hash: "0x" + "ab".repeat(32), transactions: [] };
  let upstreamCalls = 0;
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    upstreamCalls++;
    const body = JSON.parse(init.body);
    return Response.json({ jsonrpc: "2.0", id: body.id, result: blockObj });
  };
  try {
    const signer = makeSigner();
    const env = makeEnv();
    const pass = signer.signPass("arc-mainnet");
    const r1 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "eth_getBlockByNumber", params: ["finalized", false] }),
      }),
      env,
      { waitUntil() {} },
    );
    assert.equal(r1.status, 200);
    assert.equal(r1.headers.get("x-rpc-cache"), "miss");
    assert.equal(upstreamCalls, 1);

    const r2 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        body: JSON.stringify({ jsonrpc: "2.0", id: 2, method: "eth_getBlockByNumber", params: [blockHex, false] }),
      }),
      env,
      { waitUntil() {} },
    );
    assert.equal(r2.status, 200);
    assert.equal(r2.headers.get("x-rpc-cache"), "hit");
    assert.equal(upstreamCalls, 1, "numbered finalized header must serve from cache without upstream call");
    const j2 = await r2.json();
    assert.equal(j2.id, 2);
    assert.equal(j2.result.hash, blockObj.hash);
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("Members.gas persists funded-node check cooldown so cold isolates do not re-poll eth_getBalance", async () => {
  let balanceCalls = 0;
  const origFetch = globalThis.fetch;
  const gasKey = makeSigner().priv;
  globalThis.fetch = async () => {
    balanceCalls++;
    return Response.json({ jsonrpc: "2.0", id: 1, result: "0xde0b6b3a7640000" }); // 1 ETH >= LOW_WEI
  };
  try {
    const m = makeMembersDO({ GAS_KEY: gasKey });
    const node = "0x" + "33".repeat(20);
    await m.gas(node, "arc-mainnet", 5042002, "https://upstream.example/");
    await m.gas(node, "arc-mainnet", 5042002, "https://upstream.example/");
    assert.equal(balanceCalls, 1, "second cold-isolate gas check for funded node must hit drip_checked instead of upstream");
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("relay skips Members.gas on rejected RPC methods", async () => {
  resetRpcCache();
  let gasCalls = 0;
  const signer = makeSigner();
  const env = makeEnv({
    GAS_KEY: makeSigner().priv,
    MEMBERS: {
      idFromName: () => "members",
      get: () => ({
        has: async () => true,
        gas: async () => {
          gasCalls++;
          return { why: "ok" };
        },
      }),
    },
  });
  const pass = signer.signPass("arc-mainnet");
  const r = await worker.fetch(
    new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
      method: "POST",
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "debug_traceTransaction", params: [] }),
    }),
    env,
    { waitUntil(p) { p?.catch?.(() => {}); } },
  );
  const j = await r.json();
  assert.equal(j.error.code, -32601);
  assert.equal(gasCalls, 0, "refused method must never trigger Members.gas");
});

test("a block header is bought once for every node, whatever region each is in", async () => {
  const origFetch = globalThis.fetch;
  let bought = [];
  let served = (n) => ({ number: n, hash: `0xhash${n}`, transactions: [] });
  globalThis.fetch = async (_url, init) => {
    const calls = JSON.parse(init.body);
    bought.push(...calls.map((c) => c.params[0]));
    await new Promise((r) => setTimeout(r, 5));
    return Response.json(calls.map((c) => ({ jsonrpc: "2.0", id: c.id, result: served(c.params[0]) })));
  };
  try {
    const env = makeEnv();
    const store = makeMembersDO({ RPC_URL_ARC_MAINNET: env.RPC_URL_ARC_MAINNET });
    let up = true;
    env.MEMBERS = {
      idFromName: (name) => name,
      get: (name) =>
        name === "members"
          ? { has: async () => true }
          : { headers: async (network, numbers) => { assert.equal(name, `headers:${network}`); if (!up) throw new Error("gone"); return store.headers(network, numbers); } },
    };
    // A fresh cache a call: each node's region has none of the others' answers.
    const ask = async (numbers) => {
      resetRpcCache({ edgeCache: null });
      const body = numbers.map((n, i) => ({ jsonrpc: "2.0", id: 100 + i, method: "eth_getBlockByNumber", params: [n, false] }));
      const r = await worker.fetch(
        new Request(`https://rpc.unbrowse.ai/arc-mainnet/${makeSigner().signPass("arc-mainnet")}`, { method: "POST", body: JSON.stringify(body) }),
        env,
        { waitUntil() {} },
      );
      const answers = await r.json();
      assert.deepEqual(answers.map((a) => a.id), numbers.map((_, i) => 100 + i));
      return answers.map((a) => a.result);
    };
    const first = await ask(["0x1", "0x2", "0x3"]);
    assert.deepEqual(first.map((h) => h.hash), ["0xhash0x1", "0xhash0x2", "0xhash0x3"]);
    assert.deepEqual(await ask(["0x2", "0x3", "0x4"]), ["0x2", "0x3", "0x4"].map(served));
    assert.deepEqual(bought, ["0x1", "0x2", "0x3", "0x4"], "only the block no node had read is bought");

    // Two nodes at the same moment share one purchase.
    bought = [];
    const [a, b] = await Promise.all([store.headers("arc-mainnet", ["0x9"]), store.headers("arc-mainnet", ["0x9"])]);
    assert.deepEqual(a, b);
    assert.deepEqual(bought, ["0x9"]);

    // A block the provider hasn't is never kept, and a store that fails costs the node nothing but the sharing.
    served = () => null;
    assert.deepEqual(await store.headers("arc-mainnet", ["0xa"]), [null]);
    served = (n) => ({ number: n, hash: "0xlater" });
    assert.equal((await store.headers("arc-mainnet", ["0xa"]))[0].hash, "0xlater");
    up = false;
    assert.equal((await ask(["0xb"]))[0].hash, "0xlater");
  } finally {
    globalThis.fetch = origFetch;
    resetRpcCache();
  }
});

test("what a request costs the provider is said by method, and never by node", () => {
  assert.equal(spendLine([{ method: "eth_getBlockByNumber" }, { method: "eth_getBlockByNumber" }]), 'spend {"eth_getBlockByNumber":2}');
  const call = { method: "eth_call", params: [{ from: "0xnode", to: "0x8004a169aaaa", data: "0x70a08231ffff" }, "latest"] };
  assert.equal(spendLine(call), 'spend {"eth_call:0x8004a169:0x70a08231":1}');
});
