import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { registerHooks } from "node:module";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { generatePrivateKey, privateKeyToAccount } from "viem/accounts";
import {
  DEFAULT_PAY_TO,
  DEFAULT_PRICE_MICRO_USDC,
  TRANSFER_WITH_AUTHORIZATION_TYPES,
  X402_NETWORKS,
  X402_VERSION,
} from "../src/x402.js";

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

const validBody = {
  model: "clef",
  state: { goal: "Open settings" },
  questions: { action: { type: "choice", criteria: { CLICK: "Click settings", DONE: "Already open" } } },
};

function makeNonceStore() {
  const rows = new Map();
  const key = (network, payer, nonce) => `${network}:${payer}:${nonce}`;
  return {
    rows,
    async reservePayment(network, payer, nonce, amount, at) {
      const k = key(network, payer, nonce);
      const cur = rows.get(k);
      if (cur) return { ok: false, status: cur.status };
      rows.set(k, { status: "reserved", amount, at, tx: null });
      return { ok: true };
    },
    async finalizePayment(network, payer, nonce, status, tx = null) {
      const k = key(network, payer, nonce);
      const cur = rows.get(k);
      if (!cur || cur.status !== "reserved") return;
      if (status === "release") rows.delete(k);
      else rows.set(k, { ...cur, status, tx });
    },
  };
}

async function signPayment(account, network, overrides = {}) {
  const spec = X402_NETWORKS[network];
  const now = Math.floor(Date.now() / 1000);
  const auth = {
    from: overrides.from ?? account.address,
    to: overrides.to ?? DEFAULT_PAY_TO,
    value: String(overrides.value ?? DEFAULT_PRICE_MICRO_USDC),
    validAfter: String(overrides.validAfter ?? now - 60),
    validBefore: String(overrides.validBefore ?? now + 300),
    nonce: overrides.nonce ?? `0x${randomBytes(32).toString("hex")}`,
  };
  const signature = await account.signTypedData({
    domain: {
      name: overrides.domainName ?? spec.domainName,
      version: spec.domainVersion,
      chainId: spec.chainId,
      verifyingContract: overrides.asset ?? spec.asset,
    },
    types: TRANSFER_WITH_AUTHORIZATION_TYPES,
    primaryType: "TransferWithAuthorization",
    message: {
      from: auth.from,
      to: auth.to,
      value: BigInt(auth.value),
      validAfter: BigInt(auth.validAfter),
      validBefore: BigInt(auth.validBefore),
      nonce: auth.nonce,
    },
  });
  const payload = {
    x402Version: X402_VERSION,
    accepted: {
      scheme: overrides.scheme ?? "exact",
      network: overrides.networkHeader ?? network,
      asset: overrides.assetHeader ?? spec.asset,
      amount: auth.value,
      payTo: auth.to,
    },
    payload: { signature, authorization: auth },
  };
  return {
    nonce: auth.nonce,
    header: Buffer.from(JSON.stringify(payload), "utf8").toString("base64"),
  };
}

test("POST /clef/v1/systemone advertises both Arc mainnet and Base mainnet USDC in 402 challenge", async () => {
  const store = makeNonceStore();
  const aiCalls = [];
  const env = {
    MEMBERS: { idFromName: (n) => n, get: () => store },
    AI: { run: async (...args) => (aiCalls.push(args), { model: "clef", answers: {} }) },
  };

  assert.equal((await worker.fetch(new Request("https://rpc.example/clef/v1/systemone", { method: "GET" }), env)).status, 405);

  const res = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(validBody),
    }),
    env,
  );
  assert.equal(res.status, 402);
  assert.equal(res.headers.get("cache-control"), "no-store");
  const headerB64 = res.headers.get("payment-required");
  assert.ok(headerB64, "402 response must carry PAYMENT-REQUIRED header");
  const decoded = JSON.parse(Buffer.from(headerB64, "base64").toString("utf8"));
  assert.equal(decoded.x402Version, 2);
  assert.equal(decoded.accepts.length, 2);
  assert.deepEqual(
    decoded.accepts.map((a) => [a.network, a.asset, a.payTo, a.amount, a.extra.name, a.extra.version]),
    [
      ["eip155:5042", "0x3600000000000000000000000000000000000000", DEFAULT_PAY_TO, DEFAULT_PRICE_MICRO_USDC, "USDC", "2"],
      ["eip155:8453", "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913", DEFAULT_PAY_TO, DEFAULT_PRICE_MICRO_USDC, "USD Coin", "2"],
    ],
  );
  assert.deepEqual(aiCalls, []);
});

test("x402 rejects a model it does not serve before consuming payment and fails closed when facilitator is unset", async () => {
  const account = privateKeyToAccount(generatePrivateKey());
  const store = makeNonceStore();
  const signed = await signPayment(account, "eip155:5042");
  const env = {
    MEMBERS: { idFromName: (n) => n, get: () => store },
    AI: { run: async () => ({ model: "clef", answers: {} }) },
  };

  // A model the gateway does not serve is rejected with 400 before checking facilitator or reserving nonce.
  const flash = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "payment-signature": signed.header },
      body: JSON.stringify({ ...validBody, model: "clef-ultra" }),
    }),
    env,
  );
  assert.equal(flash.status, 400);
  assert.equal(store.rows.size, 0, "an unserved model must never reserve a payment nonce");

  // Unconfigured facilitator must fail closed (503) instead of granting free inference.
  const noFac = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "payment-signature": signed.header },
      body: JSON.stringify(validBody),
    }),
    env,
  );
  assert.equal(noFac.status, 503);
  assert.equal(store.rows.size, 0);
});

test("x402 accepts valid signed EIP-3009 USDC on both Arc mainnet and Base mainnet and blocks replay", async () => {
  const payer = privateKeyToAccount(generatePrivateKey());
  const stranger = privateKeyToAccount(generatePrivateKey());
  const store = makeNonceStore();
  const aiCalls = [];
  const facCalls = [];
  const reply = { model: "clef", answers: { action: { type: "choice", choice: "CLICK" } } };

  const env = {
    X402_FACILITATOR_URL: "https://facilitator.example",
    X402_FETCH: async (url, init) => {
      facCalls.push({ url, body: JSON.parse(init.body) });
      if (url.endsWith("/verify")) return Response.json({ isValid: true });
      if (url.endsWith("/settle")) return Response.json({ success: true, transaction: "0xdeadbeef" });
      return new Response("not found", { status: 404 });
    },
    MEMBERS: { idFromName: (n) => n, get: () => store },
    PER_NODE: { limit: async () => ({ success: true }) },
    AI: { run: async (...args) => (aiCalls.push(args), reply) },
  };

  // Both Arc mainnet (PAYMENT-SIGNATURE v2) and Base mainnet (X-PAYMENT v1) succeed once.
  for (const [network, headerName] of [["eip155:5042", "payment-signature"], ["eip155:8453", "x-payment"]]) {
    const signed = await signPayment(payer, network);
    const ok = await worker.fetch(
      new Request("https://rpc.example/clef/v1/systemone", {
        method: "POST",
        headers: { [headerName]: signed.header },
        body: JSON.stringify(validBody),
      }),
      env,
    );
    assert.equal(ok.status, 200, `${network} payment must succeed`);
    assert.deepEqual(await ok.json(), reply);
    const receipt = JSON.parse(Buffer.from(ok.headers.get("payment-response"), "base64").toString("utf8"));
    assert.equal(receipt.success, true);
    assert.equal(receipt.network, network);
    assert.equal(receipt.transaction, "0xdeadbeef");

    // Replaying the exact same signed nonce is rejected with 409 Conflict.
    const replay = await worker.fetch(
      new Request("https://rpc.example/clef/v1/systemone", {
        method: "POST",
        headers: { [headerName]: signed.header },
        body: JSON.stringify(validBody),
      }),
      env,
    );
    assert.equal(replay.status, 409, `${network} replayed nonce must return 409`);
  }
  assert.equal(aiCalls.length, 2);
  assert.equal(aiCalls[0][0], "@cf/cloudflare/clef");
  assert.equal(aiCalls[1][0], "@cf/cloudflare/clef");
  assert.equal(facCalls.length, 4);

  // Bad signatures / parameters rejected with 402 before hitting facilitator or DO.
  const badCases = [
    await signPayment(payer, "eip155:5042", { value: "999" }),
    await signPayment(payer, "eip155:8453", { to: stranger.address }),
    await signPayment(payer, "eip155:5042", { validBefore: Math.floor(Date.now() / 1000) - 10 }),
    await signPayment(payer, "eip155:8453", { from: stranger.address }),
    await signPayment(payer, "eip155:5042", { networkHeader: "eip155:1" }),
    await signPayment(payer, "eip155:8453", { scheme: "upto" }),
  ];
  for (const bad of badCases) {
    const res = await worker.fetch(
      new Request("https://rpc.example/clef/v1/systemone", {
        method: "POST",
        headers: { "payment-signature": bad.header },
        body: JSON.stringify(validBody),
      }),
      env,
    );
    assert.equal(res.status, 402);
  }
  assert.equal(aiCalls.length, 2);
  assert.equal(facCalls.length, 4);
});

test("x402 releases reservation on pre-settlement AI failure and locks nonce on ambiguous settle timeout", async () => {
  const payer = privateKeyToAccount(generatePrivateKey());
  const store = makeNonceStore();

  // 1. AI fails before /settle -> nonce released so caller can retry without double-paying.
  let aiShouldFail = true;
  let settleShouldThrow = false;
  const env = {
    X402_FACILITATOR_URL: "https://facilitator.example",
    X402_FETCH: async (url) => {
      if (url.endsWith("/verify")) return Response.json({ isValid: true });
      if (settleShouldThrow) throw new Error("network timeout");
      return Response.json({ success: true, transaction: "0xabc" });
    },
    MEMBERS: { idFromName: (n) => n, get: () => store },
    AI: {
      run: async () => {
        if (aiShouldFail) throw new Error("ai down");
        return { model: "clef", answers: {} };
      },
    },
  };
  const first = await signPayment(payer, "eip155:5042");
  const r1 = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "payment-signature": first.header },
      body: JSON.stringify(validBody),
    }),
    env,
  );
  assert.equal(r1.status, 502);
  assert.equal(store.rows.size, 0, "nonce must be released when AI fails before settlement");

  // Retry succeeds once AI recovers.
  aiShouldFail = false;
  const r2 = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "payment-signature": first.header },
      body: JSON.stringify(validBody),
    }),
    env,
  );
  assert.equal(r2.status, 200);

  // 2. Ambiguous /settle network error -> nonce stays locked as "uncertain" (no replay window).
  settleShouldThrow = true;
  const second = await signPayment(payer, "eip155:8453");
  const r3 = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "payment-signature": second.header },
      body: JSON.stringify(validBody),
    }),
    env,
  );
  assert.equal(r3.status, 502);
  const k = `eip155:8453:${payer.address.toLowerCase()}:${second.nonce.toLowerCase()}`;
  assert.equal(store.rows.get(k)?.status, "uncertain");

  const r4 = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "payment-signature": second.header },
      body: JSON.stringify(validBody),
    }),
    env,
  );
  assert.equal(r4.status, 409, "uncertain nonce must stay blocked against replay");

  // 3. Facilitator /verify rejection releases reservation and returns 402; rate limit returns 429; explicit /settle failure releases.
  const third = await signPayment(payer, "eip155:5042");
  const rejected = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "payment-signature": third.header },
      body: JSON.stringify(validBody),
    }),
    {
      ...env,
      X402_FETCH: async () => Response.json({ isValid: false, invalidReason: "insufficient balance" }),
    },
  );
  assert.equal(rejected.status, 402);
  assert.equal(store.rows.has(`eip155:5042:${payer.address.toLowerCase()}:${third.nonce.toLowerCase()}`), false);

  const settleDeclined = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "payment-signature": third.header },
      body: JSON.stringify(validBody),
    }),
    {
      ...env,
      X402_FETCH: async (url) =>
        url.endsWith("/verify")
          ? Response.json({ isValid: true })
          : Response.json({ success: false, errorReason: "reverted" }),
    },
  );
  assert.equal(settleDeclined.status, 402);
  assert.equal(store.rows.has(`eip155:5042:${payer.address.toLowerCase()}:${third.nonce.toLowerCase()}`), false);

  const verifyDown = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "payment-signature": third.header },
      body: JSON.stringify(validBody),
    }),
    { ...env, X402_FETCH: async () => { throw new Error("unreachable"); } },
  );
  assert.equal(verifyDown.status, 502);
  assert.equal(store.rows.has(`eip155:5042:${payer.address.toLowerCase()}:${third.nonce.toLowerCase()}`), false);

  const limited = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "payment-signature": third.header },
      body: JSON.stringify(validBody),
    }),
    { ...env, PER_NODE: { limit: async () => ({ success: false }) } },
  );
  assert.equal(limited.status, 429);
});

test("Members Durable Object SQLite reservePayment / finalizePayment enforces single-use nonces", async () => {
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
  const members = new Members({ storage: { sql } }, {});
  const nonce = `0x${"11".repeat(32)}`;
  assert.deepEqual(await members.reservePayment("eip155:5042", "0xabc", nonce, "1000", 100), { ok: true });
  assert.deepEqual(await members.reservePayment("eip155:5042", "0xabc", nonce, "1000", 101), { ok: false, status: "reserved" });
  // Same nonce on Base mainnet (eip155:8453) is scoped independently by primary key (network, payer, nonce).
  assert.deepEqual(await members.reservePayment("eip155:8453", "0xabc", nonce, "1000", 101), { ok: true });
  await members.finalizePayment("eip155:5042", "0xabc", nonce, "release");
  assert.deepEqual(await members.reservePayment("eip155:5042", "0xabc", nonce, "1000", 102), { ok: true });
  await members.finalizePayment("eip155:5042", "0xabc", nonce, "settled", "0xtx1");
  assert.deepEqual(await members.reservePayment("eip155:5042", "0xabc", nonce, "1000", 103), { ok: false, status: "settled" });
  // Releasing an already-settled nonce is a no-op (status = 'reserved' guard).
  await members.finalizePayment("eip155:5042", "0xabc", nonce, "release");
  assert.deepEqual(await members.reservePayment("eip155:5042", "0xabc", nonce, "1000", 104), { ok: false, status: "settled" });
  db.close();
});
