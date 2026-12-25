import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { test } from "node:test";
import { parseTransaction } from "viem";
import { generatePrivateKey } from "viem/accounts";
import { DRIP_WEI } from "../src/drip.js";

// The members object as the Worker runs it, with the Durable Object base stubbed the way clef.test.mjs stubs it:
// the gas path is the Worker's own, so only a test through it sees what a member node's first read does.
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "cloudflare:workers") {
      return { url: "data:text/javascript,export class DurableObject {}", shortCircuit: true };
    }
    return nextResolve(specifier, context);
  },
});
const { Members } = await import("../src/worker.js");
hooks.deregister();

// A fresh key nobody holds funds under: the gas wallet for this one send.
const KEY = generatePrivateKey();

test("a member node holding little is sent the drip on its first read of a network", async () => {
  const node = "0x1d4301d1ebca4e3b8ea5eb68201d21b096389422";
  const rows = [];
  const sql = {
    exec(statement, ...values) {
      rows.push([statement, values]);
      return { toArray: () => [], one: () => ({}) };
    },
  };
  const members = new Members({ storage: { sql } }, { GAS_KEY: KEY });
  members.ctx = { blockConcurrencyWhile: (fn) => fn() };
  members.env = { GAS_KEY: KEY };

  let raw = null;
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    const { method, params } = JSON.parse(init.body);
    const result =
      method === "eth_getBalance" ? (params[0].toLowerCase() === node ? "0x0" : "0xde0b6b3a7640000")
      : method === "eth_gasPrice" ? "0x2540be400"
      : method === "eth_getTransactionCount" ? "0x7"
      : method === "eth_sendRawTransaction" ? ((raw = params[0]), "0x" + "ab".repeat(32))
      : null;
    return Response.json({ jsonrpc: "2.0", id: 1, result });
  };
  try {
    const done = await members.gas(node, "arc-testnet", 5042002, "https://upstream.example/");
    assert.equal(done.tx, "0x" + "ab".repeat(32), `the drip went out (${JSON.stringify(done)})`);
  } finally {
    globalThis.fetch = realFetch;
  }
  const t = parseTransaction(raw);
  assert.equal(t.to.toLowerCase(), node);
  assert.equal(t.value, DRIP_WEI, "the drip itself, as drip.js names it");
  assert.ok(rows.some(([s]) => s.startsWith("UPDATE drips SET tx")), "the send is recorded, so the node is never sent two");
});
