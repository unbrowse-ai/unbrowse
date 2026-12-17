import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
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

test("Clef Flash uses the existing signed member gate and the Workers AI binding", async () => {
  const account = privateKeyToAccount(generatePrivateKey());
  const expiry = Math.floor(Date.now() / 1000) + 600;
  const passFor = async (scope) => {
    const signature = await account.signMessage({ message: passMessage(scope, expiry) });
    return `${account.address}.${expiry}.${signature}`;
  };
  const pass = await passFor("clef");
  const calls = [];
  const reply = { model: "clef-flash", answers: { action: { type: "choice", choice: "DONE" } } };
  const input = {
    model: "clef-flash",
    state: { goal: "Find books" },
    questions: { action: { type: "choice", criteria: { DONE: "Results visible" } } },
  };
  let member = false;
  let limited = false;
  const env = {
    MEMBERS: {
      idFromName: (name) => name,
      get: () => ({ has: async (node) => member && node === account.address.toLowerCase() }),
    },
    PER_NODE: { limit: async () => ({ success: !limited }) },
    AI: { run: async (...args) => (calls.push(args), reply) },
  };
  const ask = (proof, body, method = "POST") => worker.fetch(
    new Request(`https://rpc.example/clef/${proof}/v1/systemone`, { method, body }), env,
  );

  assert.equal((await ask("invalid", JSON.stringify(input))).status, 401, "the Clef path must validate its signed pass");
  assert.equal((await ask(await passFor("arc-mainnet"), JSON.stringify(input))).status, 401);
  assert.equal((await ask(pass, JSON.stringify(input), "PUT")).status, 405);
  assert.equal((await ask(pass, JSON.stringify(input))).status, 403);
  assert.deepEqual(calls, []);

  // A separate node avoids the production negative membership cache.
  const signedIn = privateKeyToAccount(generatePrivateKey());
  env.MEMBERS.get = () => ({ has: async (node) => member && node === signedIn.address.toLowerCase() });
  const signature = await signedIn.signMessage({ message: passMessage("clef", expiry) });
  const memberPass = `${signedIn.address}.${expiry}.${signature}`;
  member = true;
  limited = true;
  assert.equal((await ask(memberPass, JSON.stringify(input))).status, 429);
  limited = false;
  assert.equal((await ask(memberPass, "x".repeat(512 * 1024 + 1))).status, 413);
  assert.equal((await ask(memberPass, JSON.stringify({ ...input, model: "other" }))).status, 400);
  assert.deepEqual(calls, []);

  const response = await ask(memberPass, JSON.stringify(input));
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("cache-control"), "no-store");
  assert.deepEqual(await response.json(), reply);
  assert.deepEqual(calls, [["@cf/cloudflare/clef-flash", input]]);

  for (const name of ["wrangler.jsonc", "wrangler.staging.jsonc"]) {
    const config = readFileSync(new URL(`../${name}`, import.meta.url), "utf8");
    const parsed = JSON.parse(config.replace(/^\s*\/\/.*$/gm, ""));
    assert.equal(parsed.ai?.binding, "AI");
    assert.equal(parsed.observability.enabled, false);
  }
  console.log("ZIG_ENGINE_RPC_OK signed members reach the Clef Flash Workers AI binding");
});

test("joining with a JSON null body is a 400, not a crash", async () => {
  const response = await worker.fetch(
    new Request("https://rpc.example/members", { method: "POST", body: "null" }),
    {},
  );
  assert.equal(response.status, 400);
  assert.deepEqual(await response.json(), { error: "a node address" });
});
