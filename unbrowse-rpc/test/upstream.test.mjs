import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { test } from "node:test";
import { secp256k1 } from "@noble/curves/secp256k1";
import { keccak_256 } from "@noble/hashes/sha3";
import { passMessage, upstreamUrl } from "../src/gate.js";

const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "cloudflare:workers") {
      return { url: "data:text/javascript,export class DurableObject {}", shortCircuit: true };
    }
    return nextResolve(specifier, context);
  },
});
const { default: worker } = await import("../src/worker.js");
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
  return { addr, signPass };
}

test("upstreamUrl prefers per-network QuickNode URL over ALCHEMY_KEY and falls back cleanly", () => {
  const qnMain = "https://example.arc-mainnet.quiknode.pro/test-token/";
  const qnTest = "https://example.arc-testnet.quiknode.pro/test-token/";

  assert.equal(
    upstreamUrl("arc-mainnet", { RPC_URL_ARC_MAINNET: `  ${qnMain}  `, ALCHEMY_KEY: "demo-key" }),
    qnMain,
  );
  assert.equal(
    upstreamUrl("arc-testnet", { RPC_URL_ARC_TESTNET: qnTest, ALCHEMY_KEY: "demo-key" }),
    qnTest,
  );
  assert.equal(
    upstreamUrl("arc-mainnet", { RPC_URL_ARC_MAINNET: "   ", ALCHEMY_KEY: "demo-key" }),
    "https://arc-mainnet.g.alchemy.com/v2/demo-key",
  );
  assert.equal(
    upstreamUrl("arc-testnet", { ALCHEMY_KEY: "demo-key" }),
    "https://arc-testnet.g.alchemy.com/v2/demo-key",
  );
  assert.equal(upstreamUrl("arc-mainnet", {}), null);
  assert.equal(upstreamUrl("arc-mainnet", { RPC_URL_ARC_MAINNET: "ftp://bad.example" }), null);
  assert.equal(upstreamUrl("unknown-net", { ALCHEMY_KEY: "demo-key" }), null);
});

test("relay routes single, batch, and gas-drip calls to per-network QuickNode URL when configured", async () => {
  const qnMain = "https://example.arc-mainnet.quiknode.pro/test-token/";
  const fetchedUrls = [];
  const gasUpstreams = [];
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    fetchedUrls.push(String(url));
    const parsed = JSON.parse(init.body);
    if (Array.isArray(parsed)) {
      return Response.json(parsed.map((c) => ({ jsonrpc: "2.0", id: c.id, result: "0x99" })));
    }
    return Response.json({ jsonrpc: "2.0", id: parsed.id, result: "0x99" });
  };
  try {
    const { signPass } = makeSigner();
    const pass = signPass("arc-mainnet");
    const env = {
      RPC_URL_ARC_MAINNET: qnMain,
      ALCHEMY_KEY: "legacy-alchemy-key",
      GAS_KEY: "0x" + "11".repeat(32),
      MEMBERS: {
        idFromName: () => "members",
        get: () => ({
          has: async () => true,
          gas: async (_node, _net, _chainId, upstream) => {
            gasUpstreams.push(upstream);
            return { why: "ok" };
          },
        }),
      },
    };
    const pending = [];
    const ctx = { waitUntil: (p) => pending.push(p) };

    const r1 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "eth_blockNumber", params: [] }),
      }),
      env,
      ctx,
    );
    assert.equal(r1.status, 200);
    assert.deepEqual(await r1.json(), { jsonrpc: "2.0", id: 1, result: "0x99" });

    const r2 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify([
          { jsonrpc: "2.0", id: 2, method: "eth_blockNumber", params: [] },
          { jsonrpc: "2.0", id: 3, method: "eth_gasPrice", params: [] },
        ]),
      }),
      env,
      ctx,
    );
    assert.equal(r2.status, 200);
    await Promise.all(pending);

    assert.deepEqual(fetchedUrls, [qnMain, qnMain]);
    assert.deepEqual(gasUpstreams, [qnMain]);
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("relay fails closed with 503 when neither per-network RPC URL nor ALCHEMY_KEY is configured", async () => {
  const { signPass } = makeSigner();
  const pass = signPass("arc-mainnet");
  let fetchCalled = false;
  const origFetch = globalThis.fetch;
  globalThis.fetch = async () => {
    fetchCalled = true;
    throw new Error("must not call fetch without an upstream");
  };
  try {
    const env = {
      MEMBERS: {
        idFromName: () => "members",
        get: () => ({ has: async () => true }),
      },
    };
    const r = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 7, method: "eth_blockNumber", params: [] }),
      }),
      env,
      { waitUntil: () => {} },
    );
    assert.equal(r.status, 503);
    const body = await r.json();
    assert.match(body.error?.message || "", /upstream/i);
    assert.equal(fetchCalled, false);
  } finally {
    globalThis.fetch = origFetch;
  }
});
