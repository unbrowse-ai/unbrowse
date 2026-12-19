import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { secp256k1 } from "@noble/curves/secp256k1";
import { keccak_256 } from "@noble/hashes/sha3";
import { passMessage } from "../src/gate.js";
import { LOW_WEI } from "../src/drip.js";

const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "cloudflare:workers") {
      return { url: "data:text/javascript,export class DurableObject {}", shortCircuit: true };
    }
    return nextResolve(specifier, context);
  },
});
const { default: worker, Members } = await import("../src/worker.js");
hooks.deregister();

const TEST_KEY = "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const TEST_ADDR = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266";
const hex = (b) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
function signPass(network) {
  const exp = Math.floor(Date.now() / 1000) + 3600;
  const body = new TextEncoder().encode(passMessage(network, exp));
  const all = new Uint8Array([...new TextEncoder().encode(`\x19Ethereum Signed Message:\n${body.length}`), ...body]);
  const s = secp256k1.sign(keccak_256(all), TEST_KEY);
  const sig = "0x" + hex(s.toCompactRawBytes()) + (27 + s.recovery).toString(16);
  return `${TEST_ADDR}.${exp}.${sig}`;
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

test("relay answers eth_chainId and net_version locally without hitting upstream", async () => {
  const upstreamCalls = [];
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    const parsed = JSON.parse(init.body);
    upstreamCalls.push(parsed);
    if (Array.isArray(parsed)) {
      return Response.json(parsed.map((c) => ({ jsonrpc: "2.0", id: c.id, result: "0x1234" })));
    }
    return Response.json({ jsonrpc: "2.0", id: parsed.id, result: "0x1234" });
  };
  try {
    const pass = signPass("arc-testnet");
    const env = {
      ALCHEMY_KEY: "test-key",
      MEMBERS: {
        idFromName: () => "members",
        get: () => ({ has: async () => true }),
      },
    };
    const ctx = { waitUntil: () => {} };

    // Single eth_chainId
    const r1 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-testnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "eth_chainId", params: [] }),
      }),
      env,
      ctx,
    );
    assert.equal(r1.status, 200);
    assert.deepEqual(await r1.json(), { jsonrpc: "2.0", id: 1, result: "0x4cef52" });
    assert.equal(upstreamCalls.length, 0, "eth_chainId must not hit upstream");

    // Single net_version
    const r2 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-testnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 2, method: "net_version", params: [] }),
      }),
      env,
      ctx,
    );
    assert.equal(r2.status, 200);
    assert.deepEqual(await r2.json(), { jsonrpc: "2.0", id: 2, result: "5042002" });
    assert.equal(upstreamCalls.length, 0, "net_version must not hit upstream");

    // Mixed batch: eth_chainId + eth_blockNumber + net_version
    const r3 = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-testnet/${pass}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify([
          { jsonrpc: "2.0", id: 10, method: "eth_chainId", params: [] },
          { jsonrpc: "2.0", id: 11, method: "eth_blockNumber", params: [] },
          { jsonrpc: "2.0", id: 12, method: "net_version", params: [] },
        ]),
      }),
      env,
      ctx,
    );
    assert.equal(r3.status, 200);
    assert.deepEqual(await r3.json(), [
      { jsonrpc: "2.0", id: 10, result: "0x4cef52" },
      { jsonrpc: "2.0", id: 11, result: "0x1234" },
      { jsonrpc: "2.0", id: 12, result: "5042002" },
    ]);
    assert.equal(upstreamCalls.length, 1, "only non-static calls in a batch hit upstream");
    assert.deepEqual(upstreamCalls[0], [{ jsonrpc: "2.0", id: 11, method: "eth_blockNumber", params: [] }]);
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("Members.gas skips upstream RPC when already gassed or node holds enough gas", async () => {
  const upstreamMethods = [];
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    const body = JSON.parse(init.body);
    upstreamMethods.push(body.method);
    if (body.method === "eth_getBalance") return Response.json({ jsonrpc: "2.0", id: 1, result: "0x" + LOW_WEI.toString(16) });
    if (body.method === "eth_gasPrice") return Response.json({ jsonrpc: "2.0", id: 1, result: "0x5d21dba00" });
    throw new Error(`unexpected method: ${body.method}`);
  };
  try {
    const members = makeMembersDO({ GAS_KEY: "0x" + TEST_KEY });
    // Case 1: already gassed -> 0 upstream calls
    members.sql.exec(
      "INSERT INTO drips (node, network, tx, wei, day) VALUES (?, ?, ?, ?, ?)",
      TEST_ADDR,
      "arc-testnet",
      "0x" + "aa".repeat(32),
      "100000000000000000",
      1,
    );
    const r1 = await members.gas(TEST_ADDR, "arc-testnet", 5042002, "https://upstream.example/");
    assert.match(r1.why, /already gassed/);
    assert.deepEqual(upstreamMethods, [], "already-gassed node must make 0 upstream RPC calls");

    // Case 2: new node that already holds >= LOW_WEI -> only eth_getBalance, no eth_gasPrice
    const other = "0x" + "22".repeat(20);
    const r2 = await members.gas(other, "arc-testnet", 5042002, "https://upstream.example/");
    assert.match(r2.why, /holds enough/);
    assert.deepEqual(upstreamMethods, ["eth_getBalance"], "funded node must not call eth_gasPrice upstream");
  } finally {
    globalThis.fetch = origFetch;
  }
});
