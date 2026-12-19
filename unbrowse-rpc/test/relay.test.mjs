import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { test } from "node:test";
import { generatePrivateKey, privateKeyToAccount } from "viem/accounts";
import { passMessage } from "../src/gate.js";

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

test("a relayed JSON-RPC body past the cap is refused, not read whole and forwarded", async () => {
  const account = privateKeyToAccount(generatePrivateKey());
  const expiry = Math.floor(Date.now() / 1000) + 600;
  const signature = await account.signMessage({ message: passMessage("arc-mainnet", expiry) });
  const pass = `${account.address}.${expiry}.${signature}`;
  const env = {
    MEMBERS: {
      idFromName: (name) => name,
      get: () => ({ has: async (node) => node === account.address.toLowerCase() }),
    },
    ALCHEMY_KEY: "test-key",
  };
  const upstream = [];
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    upstream.push([url, init]);
    return Response.json({ jsonrpc: "2.0", id: 1, result: "0x1" });
  };
  try {
    const ask = (body) => worker.fetch(
      new Request(`https://rpc.example/arc-mainnet/${pass}`, { method: "POST", body }), env, {},
    );
    const call = (pad) => JSON.stringify({
      jsonrpc: "2.0", id: 1, method: "eth_call",
      params: [{ to: "0x0000000000000000000000000000000000000001", data: `0x${"00".repeat(pad)}` }, "latest"],
    });

    const big = await ask(call(600_000));
    assert.equal(big.status, 413, "a body past the cap is refused here");
    assert.deepEqual(upstream, [], "and never reaches the provider Unbrowse pays for");

    const small = await ask(call(4));
    assert.equal(small.status, 200, "a node's own call still relays");
    assert.equal(upstream.length, 1);
  } finally {
    globalThis.fetch = realFetch;
  }
});
