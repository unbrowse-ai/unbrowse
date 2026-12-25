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

test("POST /clef/v1/systemone is free by default when CLEF_CHARGE is unset", async () => {
  const aiCalls = [];
  const reply = { model: "clef", answers: { action: { type: "choice", choice: "CLICK" } } };
  const env = {
    PER_NODE: { limit: async () => ({ success: true }) },
    AI: { run: async (...args) => (aiCalls.push(args), reply) },
  };
  const res = await worker.fetch(
    new Request("https://rpc.example/clef/v1/systemone", {
      method: "POST",
      headers: { "content-type": "application/json", "cf-connecting-ip": "203.0.113.10" },
      body: JSON.stringify(validBody),
    }),
    env,
  );
  assert.equal(res.status, 200);
  assert.equal(aiCalls.length, 1);
  assert.deepEqual(await res.json(), reply);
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

/// A captcha task from a caller with no member pass while the gateway charges (`CAPTCHA_CHARGE`): the gateway answers
/// 402, the same task with a signed payment is relayed to the solver and its payment settled, and the task it started
/// is read back by that same payer with no second payment. This is what `unbrowse-node`'s solver does when no account
/// is tied to the node (`solver.rs`: pay).
test("a captcha task with no member pass is paid for, and its answer is read back without paying again", async () => {
  const account = privateKeyToAccount(generatePrivateKey());
  const store = makeNonceStore();
  store.tasks = new Map();
  store.nextTask = 41;
  store.reserveTask = async (node, today, user) => {
    const slot = store.nextTask++;
    store.tasks.set(slot, { node: node || user, task: null, today });
    return { slot };
  };
  store.settleTask = async (slot, task) => {
    const row = store.tasks.get(slot);
    if (task) row.task = task;
    else store.tasks.delete(slot);
  };
  store.ownsTask = async (node, task) => [...store.tasks.values()].some((r) => r.task === task && r.node === node);
  store.ownerOfTask = async (task) => [...store.tasks.values()].find((r) => r.task === task)?.node ?? null;
  const solverCalls = [];
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    solverCalls.push([String(url), JSON.parse(init.body)]);
    const body = String(url).endsWith("/createTask") ? { errorId: 0, taskId: 4101 } : { errorId: 0, status: "ready", solution: { gRecaptchaResponse: "paid-token" } };
    return new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
  };
  const env = {
    MEMBERS: { idFromName: (n) => n, get: () => store },
    SOLVER_KEY: "unbrowse-solver-key",
    CAPTCHA_CHARGE: "1",
    X402_FACILITATOR_URL: "https://facilitator.example",
    X402_FETCH: async () => new Response(JSON.stringify({ success: true, transaction: "0xtx" }), { status: 200, headers: { "content-type": "application/json" } }),
  };
  try {
    const task = { clientKey: "x402", task: { type: "RecaptchaV2EnterpriseTaskProxyless", websiteURL: "https://shop.example/search?q=1", websiteKey: "6Lc-site" } };
    const ask = (body, payment) =>
      worker.fetch(
        new Request("https://rpc.example/arc-testnet/x402/createTask", {
          method: "POST",
          headers: { "content-type": "application/json", ...(payment ? { "PAYMENT-SIGNATURE": payment } : {}) },
          body: JSON.stringify(body),
        }),
        env,
      );
    const unpaid = await ask(task);
    assert.equal(unpaid.status, 402, "no member pass and no payment: the task is priced");
    const challenge = JSON.parse(Buffer.from(unpaid.headers.get("payment-required"), "base64").toString("utf8"));
    assert.deepEqual(
      challenge.accepts.map((a) => [a.network, a.asset, a.payTo, a.amount, a.extra.name, a.extra.version]),
      [
        ["eip155:5042", "0x3600000000000000000000000000000000000000", DEFAULT_PAY_TO, DEFAULT_PRICE_MICRO_USDC, "USDC", "2"],
        ["eip155:8453", "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913", DEFAULT_PAY_TO, DEFAULT_PRICE_MICRO_USDC, "USD Coin", "2"],
      ],
    );

    const signed = await signPayment(account, "eip155:5042");
    const paid = await ask(task, signed.header);
    assert.equal(paid.status, 200, await paid.clone().text());
    assert.deepEqual(await paid.json(), { errorId: 0, taskId: 4101 }, "the solver's answer rides the paid reply");
    assert.equal(solverCalls.length, 1, "the task reached the solver once");
    assert.equal(solverCalls[0][1].clientKey, "unbrowse-solver-key", "with Unbrowse's key, not the payer's");
    assert.ok(paid.headers.get("payment-response"), "the settlement receipt rides the reply");
    assert.equal([...store.rows.values()].filter((r) => r.status === "settled").length, 1, "the nonce is settled, not left reserved");

    const replay = await ask(task, signed.header);
    assert.equal(replay.status, 409);
    assert.equal(solverCalls.length, 1);
    const poll = await worker.fetch(
      new Request("https://rpc.example/arc-testnet/x402/getTaskResult", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ clientKey: "x402", taskId: 4101 }),
      }),
      env,
    );
    assert.equal(poll.status, 200, "the payer reads back the task it paid for, with no second payment");
    assert.equal((await poll.json()).solution.gRecaptchaResponse, "paid-token");
  } finally {
    globalThis.fetch = realFetch;
  }
});

/// A captcha task from a caller with no member pass while the gateway does not charge (the default): it is relayed to
/// the solver free, with no 402 and no settlement, and the task it started is read back by that same caller's IP. A
/// different caller cannot read it. This is what `unbrowse-node`'s solver does when no account is tied to the node and
/// the gateway serves the captcha free.
test("a captcha task with no member pass is free while the gateway does not charge, and its answer is read back by the same caller", async () => {
  const store = makeNonceStore();
  store.tasks = new Map();
  store.nextTask = 61;
  store.reserveTask = async (node, today, user) => {
    const slot = store.nextTask++;
    store.tasks.set(slot, { node: node || user, task: null, today });
    return { slot };
  };
  store.settleTask = async (slot, task) => {
    const row = store.tasks.get(slot);
    if (task) row.task = task;
    else store.tasks.delete(slot);
  };
  store.ownsTask = async (node, task) => [...store.tasks.values()].some((r) => r.task === task && r.node === node);
  store.ownerOfTask = async (task) => [...store.tasks.values()].find((r) => r.task === task)?.node ?? null;
  const solverCalls = [];
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    solverCalls.push([String(url), JSON.parse(init.body)]);
    const body = String(url).endsWith("/createTask") ? { errorId: 0, taskId: 6101 } : { errorId: 0, status: "ready", solution: { gRecaptchaResponse: "free-token" } };
    return new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
  };
  const env = {
    MEMBERS: { idFromName: (n) => n, get: () => store },
    SOLVER_KEY: "unbrowse-solver-key",
    // No CAPTCHA_CHARGE and no X402_FACILITATOR_URL: the gateway serves the captcha free.
  };
  try {
    const task = { clientKey: "x402", task: { type: "RecaptchaV2EnterpriseTaskProxyless", websiteURL: "https://shop.example/search?q=1", websiteKey: "6Lc-site" } };
    const ask = (body, ip) =>
      worker.fetch(
        new Request("https://rpc.example/arc-testnet/x402/createTask", {
          method: "POST",
          headers: { "content-type": "application/json", "cf-connecting-ip": ip },
          body: JSON.stringify(body),
        }),
        env,
      );
    const free = await ask(task, "203.0.113.7");
    assert.equal(free.status, 200, await free.clone().text());
    assert.deepEqual(await free.json(), { errorId: 0, taskId: 6101 }, "the solver's answer rides the free reply");
    assert.equal(solverCalls.length, 1, "the task reached the solver once");
    assert.equal(solverCalls[0][1].clientKey, "unbrowse-solver-key", "with Unbrowse's key, not the caller's");
    assert.equal(free.headers.get("payment-response"), null, "no settlement receipt on a free task");

    const pollFrom = async (ip) =>
      worker.fetch(
        new Request("https://rpc.example/arc-testnet/x402/getTaskResult", {
          method: "POST",
          headers: { "content-type": "application/json", "cf-connecting-ip": ip },
          body: JSON.stringify({ clientKey: "x402", taskId: 6101 }),
        }),
        env,
      );
    const other = await pollFrom("198.51.100.9");
    assert.equal(other.status, 401, "a different caller cannot read a free task it did not start");

    const poll = await pollFrom("203.0.113.7");
    assert.equal(poll.status, 200, "the caller reads back the free task it started, with no second payment");
    assert.equal((await poll.json()).solution.gRecaptchaResponse, "free-token");
  } finally {
    globalThis.fetch = realFetch;
  }
});
