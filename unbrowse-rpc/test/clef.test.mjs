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

test("A member reaches the Clef model it names: clef is @cf/cloudflare/clef, clef-flash is @cf/cloudflare/clef-flash", async () => {
  const account = privateKeyToAccount(generatePrivateKey());
  const expiry = Math.floor(Date.now() / 1000) + 600;
  const passFor = async (scope) => {
    const signature = await account.signMessage({ message: passMessage(scope, expiry) });
    return `${account.address}.${expiry}.${signature}`;
  };
  const pass = await passFor("clef");
  const calls = [];
  const reply = { model: "clef", answers: { action: { type: "choice", choice: "DONE" } } };
  const input = {
    model: "clef",
    state: { goal: "Find books" },
    questions: { action: { type: "choice", criteria: { DONE: "Results visible", CLICK: "Open a result" } } },
  };
  const { model: _asked, ...asked } = input;
  let member = false;
  let limited = false;
  let rateKey = null;
  const env = {
    MEMBERS: {
      idFromName: (name) => name,
      get: () => ({ has: async (node) => member && node === account.address.toLowerCase() }),
    },
    PER_NODE: { limit: async ({ key }) => ((rateKey = key), { success: !limited }) },
    AI: { run: async (...args) => (calls.push(args), reply) },
  };
  const ask = (proof, body, method = "POST", headers = {}) => worker.fetch(
    new Request(`https://rpc.example/clef/${proof}/v1/systemone`, { method, body, headers }), env,
  );

  assert.equal((await ask("invalid", JSON.stringify(input))).status, 401, "the Clef path must validate its signed pass");
  assert.equal((await ask(await passFor("arc-mainnet"), JSON.stringify(input))).status, 401);
  assert.equal((await ask(pass, JSON.stringify(input), "PUT")).status, 405);
  assert.deepEqual(calls, []);

  // Regression test (UpRock 2026-12-19): a node that signed a local clef pass without signing in on unbrowse.ai
  // must still get free Clef under the IP bucket instead of HTTP 403.
  const nonMemberRes = await ask(pass, JSON.stringify(input), "POST", { "cf-connecting-ip": "203.0.113.9" });
  assert.equal(nonMemberRes.status, 200, "a valid non-member pass must fall back to free Clef, not 403");
  assert.equal(rateKey, "free:203.0.113.9", "non-member pass falls back to the IP rate-limit bucket");
  assert.deepEqual(await nonMemberRes.json(), reply);
  assert.deepEqual(calls, [["@cf/cloudflare/clef", { ...asked, model: "clef" }]]);
  calls.length = 0;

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
  assert.equal((await ask(memberPass, JSON.stringify({ ...input, questions: {} }))).status, 400);
  assert.equal((await ask(memberPass, "{bad json")).status, 400);

  const flash = await ask(memberPass, JSON.stringify({ ...input, model: "clef-flash" }));
  assert.equal(flash.status, 200, "a member asking for clef-flash is served");
  assert.deepEqual(calls, [["@cf/cloudflare/clef-flash", { ...asked, model: "clef-flash" }]]);

  calls.length = 0;
  const response = await ask(memberPass, JSON.stringify(input));
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("cache-control"), "no-store");
  assert.deepEqual(await response.json(), reply);
  assert.deepEqual(calls, [["@cf/cloudflare/clef", { ...asked, model: "clef" }]]);

  for (const name of ["wrangler.jsonc", "wrangler.staging.jsonc"]) {
    const config = readFileSync(new URL(`../${name}`, import.meta.url), "utf8");
    const parsed = JSON.parse(config.replace(/^\s*\/\/.*$/gm, ""));
    assert.equal(parsed.ai?.binding, "AI");
    assert.equal(parsed.observability.enabled, false);
  }
  console.log("ZIG_ENGINE_RPC_OK signed members reach @cf/cloudflare/clef and @cf/cloudflare/clef-flash");
});

async function memberAsk(ai) {
  const account = privateKeyToAccount(generatePrivateKey());
  const expiry = Math.floor(Date.now() / 1000) + 600;
  const signature = await account.signMessage({ message: passMessage("clef", expiry) });
  const pass = `${account.address}.${expiry}.${signature}`;
  const env = {
    MEMBERS: { idFromName: (name) => name, get: () => ({ has: async () => true }) },
    AI: { run: ai },
  };
  return (body) => worker.fetch(
    new Request(`https://rpc.example/clef/${pass}/v1/systemone`, { method: "POST", body: JSON.stringify(body) }), env,
  );
}

test("a choice with one answer is answered by the gateway and never sent to the model, which refuses it", async () => {
  // jev asks for a type target on a page with no text box: its only answer is none_of_the_above. Workers AI refuses a
  // choice with fewer than two criteria (422, "Dictionary should have at least 2 items"), and the whole decision failed.
  const calls = [];
  const ask = await memberAsk(async (model, input) => {
    calls.push([model, input]);
    return { model: "clef", answers: { click_target: { type: "choice", choice: "e1", probabilities: { none_of_the_above: 0.1, e1: 0.9 }, confidence: 0.9 } }, usage: { input_tokens: 9, output_tokens: 0 } };
  });
  const click = { type: "choice", instructions: "Choose the target.", criteria: { none_of_the_above: "No target.", e1: "link/Learn more" } };
  const only = { type: "choice", instructions: "Choose the target.", criteria: { none_of_the_above: "No target." } };
  const res = await ask({ model: "clef", state: { goal: "g" }, questions: { click_target: click, type_target: only } });
  assert.equal(res.status, 200);
  assert.deepEqual(calls, [["@cf/cloudflare/clef", { model: "clef", state: { goal: "g" }, questions: { click_target: click } }]], "the one-answer choice never reaches the model");
  const body = await res.json();
  assert.equal(body.answers.click_target.choice, "e1");
  assert.deepEqual(body.answers.type_target, { type: "choice", choice: "none_of_the_above", probabilities: { none_of_the_above: 1 }, confidence: 1 });

  calls.length = 0;
  const all = await ask({ model: "clef", state: { goal: "g" }, questions: { type_target: only } });
  assert.equal(all.status, 200, "a decision whose every choice has one answer is answered without the model");
  assert.deepEqual(calls, []);
  assert.equal((await all.json()).answers.type_target.choice, "none_of_the_above");

  const none = await ask({ model: "clef", state: { goal: "g" }, questions: { t: { type: "choice", instructions: "x", criteria: {} } } });
  assert.equal(none.status, 400, "a choice with no answer at all is the caller's mistake");
  assert.deepEqual(calls, []);
});

test("a model that refuses the decision says why, not only that Clef did not answer", async () => {
  const ask = await memberAsk(async () => {
    throw new Error("AiError: AiError: Request body failed validation: questions.x.choice.criteria: Dictionary should have at least 2 items");
  });
  const res = await ask({ model: "clef", state: "s", questions: { x: { type: "choice", instructions: "x", criteria: { a: "a", b: "b" } } } });
  assert.equal(res.status, 502);
  const { error } = await res.json();
  assert.match(error, /^Clef did not answer: /);
  assert.match(error, /failed validation/);
});

test("public decisions stay free even with legacy billing enabled", async () => {
  const url = "https://rpc.example/clef/v1/systemone";
  const questions = { action: { type: "choice", instructions: "Pick the next action", criteria: { DONE: "Visible", CLICK: "Open" } } };
  const state = { goal: "Find books" };
  const calls = [];
  const env = {
    CLEF_CHARGE: "1", CAPTCHA_CHARGE: "1",
    PER_NODE: { limit: async () => ({ success: true }) },
    AI: { run: async (id, input) => {
      calls.push([id, input]);
      return { answers: { action: { type: "choice", choice: "DONE" } } };
    } },
  };
  const ask = (model, headers = {}) => worker.fetch(new Request(url, {
    method: "POST", headers, body: JSON.stringify({ model, state, questions }),
  }), env);
  for (const model of ["clef", "clef-flash"]) {
    const res = await ask(model, model === "clef" ? {} : { "payment-signature": "ignored" });
    assert.equal(res.status, 200, model + " must be free");
    assert.equal((await res.json()).answers.action.choice, "DONE");
    assert.deepEqual(calls.at(-1), ["@cf/cloudflare/" + model, { model, state, questions }]);
    for (const h of ["payment-required", "payment-response", "x-payment-response"]) assert.ok(!res.headers.has(h));
  }
  assert.equal((await ask("unknown")).status, 400);
  env.PER_NODE.limit = async () => ({ success: false });
  assert.equal((await ask("clef")).status, 429);
  assert.equal(calls.length, 2);
});

test("joining with a JSON null body is a 400, not a crash", async () => {
  const response = await worker.fetch(
    new Request("https://rpc.example/members", { method: "POST", body: "null" }),
    {},
  );
  assert.equal(response.status, 400);
  assert.deepEqual(await response.json(), { error: "a node address" });
});
