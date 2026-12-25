// Edge + in-isolate read caching, in-flight coalescing, write-aware bypass, and stale-on-429 fallback for unbrowse-rpc.
//
// Why this exists: older public nodes (v13.22.0 / v13.23.0-rc.1..3) poll wallet_token_balances (eth_getBalance + 2x
// eth_call) every 1s when unfunded, and every node runs a 60s chain pass. Without edge caching, ~97% of requests hit
// QuickNode 1:1 (~900k req/day from <10 active nodes), burning 80M monthly credits in ~48 hours.
//
// Invariants:
//   - Only deterministic public read methods in `METHODS` are cached; writes (`eth_sendRawTransaction`), nonces
//     (`eth_getTransactionCount`), gas estimates (`eth_estimateGas`), and any `"pending"` tag are NEVER cached.
//   - JSON-RPC errors, non-200 upstream responses, null blocks/receipts/txs, and unmined txs (no `blockHash`) are
//     NEVER cached.
//   - After a node sends `eth_sendRawTransaction` on a network, mutable reads (`latest`/`safe`/`finalized` state and
//     numbered logs) bypass cache for that node for `WRITE_BYPASS_MS` (15s) while refreshing the cache on reply.
//   - No pass, address secret, or upstream URL is ever put in a cache URL or response header.

const HEX_RE = /^0x[0-9a-fA-F]+$/;

/** Maximum entries held in one Worker isolate's in-memory LRU cache. */
export const MAX_MEM_ENTRIES = 4096;
/** Maximum serialized JSON byte size of a single cached result (guards isolate memory against huge log responses). */
export const MAX_CACHED_BYTES = 256 * 1024;
/** How long a node's mutable reads bypass cache after it submits `eth_sendRawTransaction`. */
export const WRITE_BYPASS_MS = 15_000;

const EDGE_CACHE_PATH = "/__rpc_cache/v1";
const FINALITY_DEPTH = 32n;

/** Parses a `0x...` hex block number string into BigInt, or null. */
function parseHexBigInt(v) {
  if (typeof v !== "string" || !HEX_RE.test(v)) return null;
  try {
    return BigInt(v);
  } catch {
    return null;
  }
}

/** Deterministic deep normalization: lowercase hex strings, sorted object keys, undefined fields omitted. */
export function canonicalize(value) {
  if (typeof value === "string") {
    return HEX_RE.test(value) ? value.toLowerCase() : value;
  }
  if (Array.isArray(value)) {
    return value.map(canonicalize);
  }
  if (value && typeof value === "object") {
    const out = {};
    for (const k of Object.keys(value).sort()) {
      if (value[k] !== undefined) out[k] = canonicalize(value[k]);
    }
    return out;
  }
  return value;
}

function isHexBlock(tag) {
  return typeof tag === "string" && HEX_RE.test(tag);
}

function isPendingTag(tag) {
  return typeof tag === "string" && tag.toLowerCase() === "pending";
}

function normalizeTag(tag) {
  if (tag === undefined || tag === null) return "latest";
  if (typeof tag === "string") return tag.toLowerCase();
  return tag;
}

/** Normalizes params so omitted default `"latest"` tags share one key with explicit `"latest"`. */
function normalizedParams(method, params) {
  const arr = Array.isArray(params) ? params : [];
  if (method === "eth_getBalance" || method === "eth_getCode") {
    if (arr.length === 1) return [arr[0], "latest"];
  } else if (method === "eth_call") {
    if (arr.length === 1) return [arr[0], "latest"];
  } else if (method === "eth_getStorageAt") {
    if (arr.length === 2) return [arr[0], arr[1], "latest"];
  }
  return arr;
}

/** Canonical cache key for a relayed JSON-RPC call on `network`. */
export function cacheKey(network, call) {
  const method = call?.method || "";
  const params = canonicalize(normalizedParams(method, call?.params));
  return `${network}\0${method}\0${JSON.stringify(params)}`;
}

/** Caching policy for one JSON-RPC call, or `null` if the call must never be cached.
 *  `knownHead` (optional BigInt) lets historical `eth_getLogs` windows and finalized numbered blocks use long immutable TTLs. */
export function cachePolicy(call, knownHead = null) {
  const method = call?.method;
  const params = Array.isArray(call?.params) ? call.params : [];
  if (typeof method !== "string") return null;

  switch (method) {
    case "eth_sendRawTransaction":
    case "eth_getTransactionCount":
    case "eth_estimateGas":
      return null;

    case "eth_syncing":
      return {
        ttlMs: 30_000,
        staleMs: 120_000,
        mutable: false,
        cacheableResult: (r) => r !== undefined,
        ttlMsForResult: () => 30_000,
      };

    case "eth_blockNumber":
      return {
        ttlMs: 10_000,
        staleMs: 90_000,
        mutable: true,
        cacheableResult: (r) => typeof r === "string",
        ttlMsForResult: () => 10_000,
      };

    case "eth_gasPrice":
    case "eth_maxPriorityFeePerGas":
      return {
        ttlMs: 30_000,
        staleMs: 180_000,
        mutable: false,
        cacheableResult: (r) => typeof r === "string",
        ttlMsForResult: () => 30_000,
      };

    case "eth_feeHistory": {
      if (isPendingTag(params[1])) return null;
      return {
        ttlMs: 30_000,
        staleMs: 180_000,
        mutable: false,
        cacheableResult: (r) => r != null && typeof r === "object",
        ttlMsForResult: () => 30_000,
      };
    }

    case "eth_getBlockByNumber": {
      const tag = normalizeTag(params[0]);
      if (tag === "pending") return null;
      if (isHexBlock(tag)) {
        const n = parseHexBigInt(tag);
        const finalized = knownHead !== null && n !== null && n + FINALITY_DEPTH <= knownHead;
        const ttlMs = finalized ? 3_600_000 : 120_000;
        const staleMs = finalized ? 86_400_000 : 600_000;
        return {
          ttlMs,
          staleMs,
          mutable: false,
          cacheableResult: (r) => r != null && typeof r === "object",
          ttlMsForResult: () => ttlMs,
        };
      }
      if (tag === "finalized" || tag === "safe") {
        return {
          ttlMs: 15_000,
          staleMs: 120_000,
          mutable: true,
          cacheableResult: (r) => r != null && typeof r === "object",
          ttlMsForResult: () => 15_000,
        };
      }
      if (tag === "latest" || tag === "earliest") {
        const ttlMs = tag === "earliest" ? 3_600_000 : 10_000;
        return {
          ttlMs,
          staleMs: tag === "earliest" ? 86_400_000 : 90_000,
          mutable: tag === "latest",
          cacheableResult: (r) => r != null && typeof r === "object",
          ttlMsForResult: () => ttlMs,
        };
      }
      return null;
    }

    case "eth_getBlockByHash":
      return {
        ttlMs: 3_600_000,
        staleMs: 86_400_000,
        mutable: false,
        cacheableResult: (r) => r != null && typeof r === "object",
        ttlMsForResult: () => 3_600_000,
      };

    case "eth_getBlockReceipts": {
      const tag = normalizeTag(params[0]);
      if (!isHexBlock(tag)) return null;
      const n = parseHexBigInt(tag);
      const finalized = (tag.length === 66) || (knownHead !== null && n !== null && n + FINALITY_DEPTH <= knownHead);
      const ttlMs = finalized ? 3_600_000 : 120_000;
      return {
        ttlMs,
        staleMs: finalized ? 86_400_000 : 600_000,
        mutable: false,
        cacheableResult: (r) => Array.isArray(r),
        ttlMsForResult: () => ttlMs,
      };
    }

    case "eth_getTransactionByHash":
    case "eth_getTransactionReceipt":
      return {
        ttlMs: 3_600_000,
        staleMs: 86_400_000,
        mutable: false,
        // Never cache null (unmined) or mempool txs without a blockHash.
        cacheableResult: (r) => r != null && typeof r === "object" && typeof r.blockHash === "string" && r.blockHash.length > 2,
        ttlMsForResult: () => 3_600_000,
      };

    case "eth_getBalance":
    case "eth_call":
    case "eth_getStorageAt": {
      const tagIdx = method === "eth_getStorageAt" ? 2 : 1;
      const tag = normalizeTag(params[tagIdx]);
      if (tag === "pending") return null;
      if (isHexBlock(tag)) {
        const n = parseHexBigInt(tag);
        const finalized = knownHead !== null && n !== null && n + FINALITY_DEPTH <= knownHead;
        const ttlMs = finalized ? 600_000 : 120_000;
        return {
          ttlMs,
          staleMs: finalized ? 3_600_000 : 600_000,
          mutable: false,
          cacheableResult: (r) => typeof r === "string",
          ttlMsForResult: () => ttlMs,
        };
      }
      if (tag === "latest" || tag === "safe" || tag === "finalized" || tag === "earliest") {
        const ttlMs = tag === "earliest" ? 3_600_000 : 20_000;
        return {
          ttlMs,
          staleMs: tag === "earliest" ? 86_400_000 : 180_000,
          mutable: tag !== "earliest",
          cacheableResult: (r) => typeof r === "string",
          ttlMsForResult: () => ttlMs,
        };
      }
      return null;
    }

    case "eth_getCode": {
      const tag = normalizeTag(params[1]);
      if (tag === "pending") return null;
      const isHist = isHexBlock(tag) || tag === "earliest";
      return {
        ttlMs: 3_600_000,
        staleMs: 86_400_000,
        mutable: !isHist,
        cacheableResult: (r) => typeof r === "string",
        ttlMsForResult: (r) => (r && r !== "0x" && r !== "0x0" ? 3_600_000 : 15_000),
      };
    }

    case "eth_getLogs": {
      const f = params[0] && typeof params[0] === "object" ? params[0] : {};
      if (typeof f.blockHash === "string" && f.blockHash.length > 2) {
        return {
          ttlMs: 3_600_000,
          staleMs: 86_400_000,
          mutable: false,
          cacheableResult: (r) => Array.isArray(r),
          ttlMsForResult: () => 3_600_000,
        };
      }
      const fromN = parseHexBigInt(f.fromBlock);
      const toN = parseHexBigInt(f.toBlock);
      // Historical completed windows (provably below finalized head, or full 10k-block backfill chunks) are immutable.
      const isFinalized = knownHead !== null && toN !== null && toN + FINALITY_DEPTH <= knownHead;
      const isFullWindow = fromN !== null && toN !== null && toN >= fromN && toN - fromN + 1n === 10_000n;
      if (isFinalized) {
        return {
          ttlMs: 3_600_000,
          staleMs: 86_400_000,
          mutable: false,
          cacheableResult: (r) => Array.isArray(r),
          ttlMsForResult: () => 3_600_000,
        };
      }
      if (isFullWindow) {
        return {
          ttlMs: 900_000,
          staleMs: 3_600_000,
          mutable: false,
          cacheableResult: (r) => Array.isArray(r),
          ttlMsForResult: () => 900_000,
        };
      }
      return {
        ttlMs: 30_000,
        staleMs: 180_000,
        mutable: true,
        cacheableResult: (r) => Array.isArray(r),
        ttlMsForResult: () => 30_000,
      };
    }

    default:
      return null;
  }
}

async function sha256Hex(text) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join("");
}

function defaultEdgeCache() {
  return typeof globalThis.caches !== "undefined" && globalThis.caches && globalThis.caches.default
    ? globalThis.caches.default
    : null;
}

/** Two-tier JSON-RPC read cache (in-isolate LRU + optional Cloudflare Edge Cache) with in-flight coalescing
 *  and per-node post-write freshness bypass. */
export class RpcCache {
  constructor(opts = {}) {
    this.now = opts.now || (() => Date.now());
    this.maxEntries = opts.maxEntries || MAX_MEM_ENTRIES;
    this.edgeCache = opts.edgeCache !== undefined ? opts.edgeCache : defaultEdgeCache();
    this.mem = new Map();
    this.inflight = new Map();
    this.recentWrites = new Map();
    this.heads = new Map();
  }

  /** Tracks the highest block number observed on `network` so finalized blocks/logs can be cached as immutable. */
  noteHead(network, method, result) {
    if (!network || result == null) return;
    let n = null;
    if (method === "eth_blockNumber") n = parseHexBigInt(result);
    else if (method === "eth_getBlockByNumber" && typeof result === "object") n = parseHexBigInt(result.number);
    if (n === null) return;
    const prev = this.heads.get(network);
    if (prev === undefined || n > prev) this.heads.set(network, n);
  }

  knownHead(network) {
    return this.heads.get(network) ?? null;
  }

  noteWrite(node, network) {
    if (!node || !network) return;
    if (this.recentWrites.size >= 4096) this.recentWrites.clear();
    this.recentWrites.set(`${network}\0${node.toLowerCase()}`, this.now() + WRITE_BYPASS_MS);
  }

  hasRecentWrite(node, network) {
    if (!node || !network) return false;
    const k = `${network}\0${node.toLowerCase()}`;
    const until = this.recentWrites.get(k);
    if (!until) return false;
    if (this.now() >= until) {
      this.recentWrites.delete(k);
      return false;
    }
    return true;
  }

  _memSet(key, entry) {
    if (this.mem.has(key)) this.mem.delete(key);
    else if (this.mem.size >= this.maxEntries) {
      const oldest = this.mem.keys().next().value;
      if (oldest !== undefined) this.mem.delete(oldest);
    }
    this.mem.set(key, entry);
  }

  /** Synthetic GET Request on the Worker's own active zone origin (required for Cloudflare `caches.default` persistence). */
  async _edgeRequest(origin, network, key) {
    const base = (origin || "https://rpc.unbrowse.ai").replace(/\/+$/, "");
    const hash = await sha256Hex(key);
    return new Request(`${base}${EDGE_CACHE_PATH}/${encodeURIComponent(network)}/${hash}`, { method: "GET" });
  }

  /** Looks up `key` in Tier-1 memory, then Tier-2 edge cache. Returns `{ state: "fresh"|"stale"|"miss", result? }`. */
  async get(key, network, origin) {
    const t = this.now();
    const hit = this.mem.get(key);
    if (hit) {
      if (t < hit.expiresAt) {
        this.mem.delete(key);
        this.mem.set(key, hit);
        return { state: "fresh", result: hit.result };
      }
      if (t < hit.staleUntil) {
        return { state: "stale", result: hit.result };
      }
      this.mem.delete(key);
    }

    const edge = this.edgeCache;
    if (!edge) return { state: "miss" };
    try {
      const req = await this._edgeRequest(origin, network, key);
      const res = await edge.match(req);
      if (!res) return { state: "miss" };
      const data = await res.json();
      if (!data || typeof data.storedAt !== "number" || typeof data.ttlMs !== "number") return { state: "miss" };
      const expiresAt = data.storedAt + data.ttlMs;
      const staleUntil = data.storedAt + (data.staleMs || data.ttlMs);
      if (t >= staleUntil) return { state: "miss" };
      this._memSet(key, { result: data.result, expiresAt, staleUntil });
      return t < expiresAt ? { state: "fresh", result: data.result } : { state: "stale", result: data.result };
    } catch {
      return { state: "miss" };
    }
  }

  /** Stores a valid JSON-RPC `result` in Tier-1 memory and (asynchronously via `ctx.waitUntil`) Tier-2 edge cache. */
  async set(key, network, result, policy, ctx, origin) {
    if (!policy || !policy.cacheableResult(result)) return;
    const ttlMs = policy.ttlMsForResult ? policy.ttlMsForResult(result) : policy.ttlMs;
    if (!ttlMs || ttlMs <= 0) return;
    const staleMs = Math.max(ttlMs, policy.staleMs || ttlMs);
    const storedAt = this.now();
    let payload;
    try {
      payload = JSON.stringify({ result, storedAt, ttlMs, staleMs });
    } catch {
      return;
    }
    if (payload.length > MAX_CACHED_BYTES) return;

    this._memSet(key, { result, expiresAt: storedAt + ttlMs, staleUntil: storedAt + staleMs });

    const edge = this.edgeCache;
    if (!edge) return;
    const putWork = (async () => {
      try {
        const req = await this._edgeRequest(origin, network, key);
        const maxAgeSec = Math.max(1, Math.ceil(staleMs / 1000));
        const res = new Response(payload, {
          status: 200,
          headers: {
            "content-type": "application/json",
            "cache-control": `public, max-age=${maxAgeSec}`,
          },
        });
        await edge.put(req, res);
      } catch {
        // Edge cache write failure is non-fatal.
      }
    })();
    if (ctx && typeof ctx.waitUntil === "function") ctx.waitUntil(putWork);
    else await putWork;
  }

  /** Coalesces concurrent upstream fetches for the same `key` within this isolate. */
  coalesce(key, fetcher) {
    const existing = this.inflight.get(key);
    if (existing) return existing;
    const promise = (async () => {
      try {
        return await fetcher();
      } finally {
        if (this.inflight.get(key) === promise) this.inflight.delete(key);
      }
    })();
    this.inflight.set(key, promise);
    return promise;
  }
}
