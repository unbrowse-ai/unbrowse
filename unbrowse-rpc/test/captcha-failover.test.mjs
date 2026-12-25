import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { secp256k1 } from "@noble/curves/secp256k1";
import { keccak_256 } from "@noble/hashes/sha3";
import { passMessage } from "../src/gate.js";
import {
  CAPSOLVER,
  SOLVER,
  csId,
  fallbackFor,
  parseProxy,
  shouldFailover,
} from "../src/captcha.js";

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
  const ctx = { storage: { sql }, blockConcurrencyWhile: (fn) => fn() };
  const doInst = new Members(ctx, env);
  doInst.ctx = ctx;
  doInst.env = env;
  return doInst;
}

function makeEnv(extra = {}) {
  const members = makeMembersDO(extra);
  return {
    SOLVER_KEY: "2c-test-key",
    CAPSOLVER_API_KEY: "cs-test-key",
    MEMBERS: {
      idFromName: () => "members",
      get: () => ({
        has: async () => true,
        reserveTask: (node, today, user) => members.reserveTask(node, today, user),
        settleTask: (slot, task) => members.settleTask(slot, task),
        ownsTask: (node, task) => members.ownsTask(node, task),
        ownerOfTask: (task) => members.ownerOfTask(task),
      }),
    },
    ...extra,
  };
}

const UA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

test("parseProxy parses CapSolver colon and URL proxy formats into 2Captcha structured proxy fields", () => {
  assert.deepEqual(parseProxy("1.2.3.4:5001:user:pass"), {
    proxyType: "http",
    proxyAddress: "1.2.3.4",
    proxyPort: 5001,
    proxyLogin: "user",
    proxyPassword: "pass",
  });
  assert.deepEqual(parseProxy("socks5:10.0.0.1:1080:u:p:w:d"), {
    proxyType: "socks5",
    proxyAddress: "10.0.0.1",
    proxyPort: 1080,
    proxyLogin: "u",
    proxyPassword: "p:w:d",
  });
  assert.deepEqual(parseProxy("http://alice:s%40cret@proxy.example:8080"), {
    proxyType: "http",
    proxyAddress: "proxy.example",
    proxyPort: 8080,
    proxyLogin: "alice",
    proxyPassword: "s@cret",
  });
  assert.deepEqual(parseProxy("https://proxy.example:8443"), {
    proxyType: "http",
    proxyAddress: "proxy.example",
    proxyPort: 8443,
  });
  assert.deepEqual(parseProxy("1.2.3.4:8080"), {
    proxyType: "http",
    proxyAddress: "1.2.3.4",
    proxyPort: 8080,
  });
  assert.equal(parseProxy("not-a-proxy"), null);
  assert.equal(parseProxy("1.2.3.4:99999"), null);
});

test("fallbackFor translates DatadomeSliderTask to 2Captcha and proxyless token tasks to CapSolver, leaving unsupported tasks null", () => {
  const dd = fallbackFor({
    task: {
      type: "DatadomeSliderTask",
      websiteURL: "https://shop.example/item",
      captchaUrl: "https://geo.captcha-delivery.com/captcha/?initialCid=x&t=fe",
      proxy: "1.2.3.4:5001:user:pass",
      userAgent: UA,
    },
  });
  assert.deepEqual(dd, {
    vendor: "twocaptcha",
    task: {
      type: "DataDomeSliderTask",
      websiteURL: "https://shop.example/item",
      captchaUrl: "https://geo.captcha-delivery.com/captcha/?initialCid=x&t=fe",
      userAgent: UA,
      proxyType: "http",
      proxyAddress: "1.2.3.4",
      proxyPort: 5001,
      proxyLogin: "user",
      proxyPassword: "pass",
    },
  });

  // Datadome without websiteURL cannot cleanly translate to 2Captcha
  assert.equal(
    fallbackFor({
      task: {
        type: "DatadomeSliderTask",
        captchaUrl: "https://geo.captcha-delivery.com/captcha/?initialCid=x&t=fe",
        proxy: "1.2.3.4:5001:user:pass",
        userAgent: UA,
      },
    }),
    null,
  );

  // AntiCloudflareTask has no direct 2Captcha cookie fallback
  assert.equal(
    fallbackFor({
      task: {
        type: "AntiCloudflareTask",
        websiteURL: "https://example.com/",
        proxy: "1.2.3.4:5001:user:pass",
      },
    }),
    null,
  );

  // TurnstileTaskProxyless -> AntiTurnstileTaskProxyLess with nested metadata
  const ts = fallbackFor({
    task: {
      type: "TurnstileTaskProxyless",
      websiteURL: "https://example.com/login",
      websiteKey: "0x4AAAAAAA",
      action: "login",
      data: "cdata-val",
    },
  });
  assert.deepEqual(ts, {
    vendor: "capsolver",
    task: {
      type: "AntiTurnstileTaskProxyLess",
      websiteURL: "https://example.com/login",
      websiteKey: "0x4AAAAAAA",
      metadata: { action: "login", cdata: "cdata-val" },
    },
  });

  // RecaptchaV2EnterpriseTaskProxyless -> ReCaptchaV2EnterpriseTaskProxyLess
  const rc = fallbackFor({
    task: {
      type: "RecaptchaV2EnterpriseTaskProxyless",
      websiteURL: "https://example.com/",
      websiteKey: "6Lc-key",
      isInvisible: true,
      pageAction: "submit",
    },
  });
  assert.deepEqual(rc, {
    vendor: "capsolver",
    task: {
      type: "ReCaptchaV2EnterpriseTaskProxyLess",
      websiteURL: "https://example.com/",
      websiteKey: "6Lc-key",
      isInvisible: true,
      pageAction: "submit",
    },
  });

  // Picture tasks stay 2Captcha-only
  assert.equal(fallbackFor({ task: { type: "CoordinatesTask", body: "abc" } }), null);
  assert.equal(fallbackFor({ task: { type: "GridTask", body: "abc" } }), null);
});

test("shouldFailover triggers on network/5xx errors or vendor errorId != 0, never on healthy task creation", () => {
  assert.equal(shouldFailover(200, { errorId: 0, taskId: "12345" }), false);
  assert.equal(shouldFailover(502, null), true);
  assert.equal(shouldFailover(200, { errorId: 1, errorCode: "ERROR_ZERO_BALANCE" }), true);
  assert.equal(shouldFailover(200, { errorId: 1, errorCode: "ERROR_SERVICE_UNAVAILABLE" }), true);
  assert.equal(shouldFailover(200, { errorId: 0 }), true, "missing taskId should fail over");
});

test("DatadomeSliderTask transparently fails over from CapSolver to 2Captcha on error and getTaskResult routes to 2Captcha", async () => {
  const calls = [];
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    const parsed = JSON.parse(init.body);
    calls.push({ url: String(url), body: parsed });
    if (String(url).startsWith(CAPSOLVER)) {
      return Response.json({ errorId: 1, errorCode: "ERROR_ZERO_BALANCE", errorDescription: "zero balance" });
    }
    if (String(url) === `${SOLVER}/createTask`) {
      return Response.json({ errorId: 0, taskId: 987654321 });
    }
    if (String(url) === `${SOLVER}/getTaskResult`) {
      return Response.json({ errorId: 0, status: "ready", solution: { cookie: "datadome=ok" } });
    }
    throw new Error(`unexpected ${url}`);
  };
  try {
    const signer = makeSigner();
    const pass = signer.signPass("arc-mainnet");
    const env = makeEnv();
    const ctx = { waitUntil: () => {} };

    const createRes = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}/createTask`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          task: {
            type: "DatadomeSliderTask",
            websiteURL: "https://shop.example/item",
            captchaUrl: "https://geo.captcha-delivery.com/captcha/?initialCid=x&t=fe",
            proxy: "1.2.3.4:5001:user:pass",
            userAgent: UA,
          },
        }),
      }),
      env,
      ctx,
    );
    assert.equal(createRes.status, 200);
    assert.equal(createRes.headers.get("x-solver-vendor"), "twocaptcha");
    assert.equal(createRes.headers.get("x-solver-failover"), "1");
    const created = await createRes.json();
    assert.deepEqual(created, { errorId: 0, taskId: 987654321 });

    assert.equal(calls.length, 2);
    assert.equal(calls[0].url, `${CAPSOLVER}/createTask`);
    assert.equal(calls[1].url, `${SOLVER}/createTask`);
    assert.equal(calls[1].body.clientKey, "2c-test-key");
    assert.equal(calls[1].body.task.type, "DataDomeSliderTask");
    assert.equal(calls[1].body.task.proxyAddress, "1.2.3.4");
    assert.equal(calls[1].body.task.proxyPort, 5001);

    // Polling getTaskResult with numeric taskId routes directly to 2Captcha
    const pollRes = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}/getTaskResult`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ taskId: 987654321 }),
      }),
      env,
      ctx,
    );
    assert.equal(pollRes.status, 200);
    assert.deepEqual(await pollRes.json(), { errorId: 0, status: "ready", solution: { cookie: "datadome=ok" } });
    assert.equal(calls[2].url, `${SOLVER}/getTaskResult`);
    assert.equal(calls[2].body.taskId, 987654321);
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("TurnstileTaskProxyless transparently fails over from 2Captcha to CapSolver (with cs- taskId) and getTaskResult routes to CapSolver", async () => {
  const calls = [];
  const uuid = "61138bb6-19fb-11ec-a9c8-0242ac110006";
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    const parsed = JSON.parse(init.body);
    calls.push({ url: String(url), body: parsed });
    if (String(url).startsWith(SOLVER)) {
      throw new Error("2captcha network timeout");
    }
    if (String(url) === `${CAPSOLVER}/createTask`) {
      return Response.json({ errorId: 0, taskId: uuid });
    }
    if (String(url) === `${CAPSOLVER}/getTaskResult`) {
      return Response.json({ errorId: 0, status: "ready", solution: { token: "ts-token-ok" } });
    }
    throw new Error(`unexpected ${url}`);
  };
  try {
    const signer = makeSigner();
    const pass = signer.signPass("arc-mainnet");
    const env = makeEnv();
    const ctx = { waitUntil: () => {} };

    const createRes = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}/createTask`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          task: {
            type: "TurnstileTaskProxyless",
            websiteURL: "https://example.com/",
            websiteKey: "0x4AAAAAAA",
            action: "verify",
            data: "cdata123",
          },
        }),
      }),
      env,
      ctx,
    );
    assert.equal(createRes.status, 200);
    assert.equal(createRes.headers.get("x-solver-vendor"), "capsolver");
    assert.equal(createRes.headers.get("x-solver-failover"), "1");
    const created = await createRes.json();
    assert.deepEqual(created, { errorId: 0, taskId: csId(uuid) });

    assert.equal(calls[1].url, `${CAPSOLVER}/createTask`);
    assert.equal(calls[1].body.clientKey, "cs-test-key");
    assert.equal(calls[1].body.task.type, "AntiTurnstileTaskProxyLess");
    assert.deepEqual(calls[1].body.task.metadata, { action: "verify", cdata: "cdata123" });

    // Polling getTaskResult with cs-<uuid> routes to CapSolver with unwrapped uuid
    const pollRes = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}/getTaskResult`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ taskId: csId(uuid) }),
      }),
      env,
      ctx,
    );
    assert.equal(pollRes.status, 200);
    assert.deepEqual(await pollRes.json(), { errorId: 0, status: "ready", solution: { token: "ts-token-ok" } });
    assert.equal(calls[2].url, `${CAPSOLVER}/getTaskResult`);
    assert.equal(calls[2].body.taskId, uuid);
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("missing primary key seamlessly routes DatadomeSliderTask directly to 2Captcha when SOLVER_KEY is configured", async () => {
  const calls = [];
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    calls.push({ url: String(url), body: JSON.parse(init.body) });
    return Response.json({ errorId: 0, taskId: 445566 });
  };
  try {
    const signer = makeSigner();
    const pass = signer.signPass("arc-mainnet");
    const env = makeEnv({ CAPSOLVER_API_KEY: "" });
    const ctx = { waitUntil: () => {} };

    const res = await worker.fetch(
      new Request(`https://rpc.unbrowse.ai/arc-mainnet/${pass}/createTask`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          task: {
            type: "DatadomeSliderTask",
            websiteURL: "https://shop.example/item",
            captchaUrl: "https://geo.captcha-delivery.com/captcha/?initialCid=x&t=fe",
            proxy: "1.2.3.4:5001:user:pass",
            userAgent: UA,
          },
        }),
      }),
      env,
      ctx,
    );
    assert.equal(res.status, 200);
    assert.equal(res.headers.get("x-solver-vendor"), "twocaptcha");
    assert.equal(res.headers.get("x-solver-failover"), "1");
    assert.deepEqual(await res.json(), { errorId: 0, taskId: 445566 });
    assert.equal(calls.length, 1);
    assert.equal(calls[0].url, `${SOLVER}/createTask`);
  } finally {
    globalThis.fetch = origFetch;
  }
});
