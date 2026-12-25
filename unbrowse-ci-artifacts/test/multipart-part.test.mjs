import assert from "node:assert/strict";
import { test } from "node:test";
import worker from "../src/worker.js";

const segment = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");

// A part number that is not a whole number is refused before the upload is resumed:
// Number("abc") is NaN, and NaN < 1 is false, so it used to reach R2 as a part number.
test("a multipart part number that is not a whole number is refused, not resumed", async () => {
  const pair = await crypto.subtle.generateKey(
    { name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" },
    true,
    ["sign", "verify"],
  );
  const jwk = { ...(await crypto.subtle.exportKey("jwk", pair.publicKey)), kid: "test-kid", alg: "RS256", use: "sig" };
  const header = segment({ alg: "RS256", kid: "test-kid" });
  const payload = segment({
    iss: "https://token.actions.githubusercontent.com",
    aud: "unbrowse-ci-artifacts",
    repository: "unbrowse-ai/unbrowse",
    exp: Math.floor(Date.now() / 1000) + 3600,
    run_id: "1",
  });
  const signature = Buffer.from(
    await crypto.subtle.sign("RSASSA-PKCS1-v1_5", pair.privateKey, new TextEncoder().encode(`${header}.${payload}`)),
  ).toString("base64url");

  const resumed = [];
  const env = {
    ARTIFACTS: {
      resumeMultipartUpload: (key, uploadId) => {
        resumed.push([key, uploadId]);
        return { uploadPart: async (partNumber) => ({ partNumber, etag: "etag-1" }) };
      },
    },
  };
  const ask = (partNumber) =>
    worker.fetch(
      new Request(
        `https://artifacts.example/v1/multipart/part?key=runs/1/a.bin&uploadId=up-1&partNumber=${encodeURIComponent(partNumber)}`,
        { method: "PUT", body: "chunk", headers: { Authorization: `Bearer ${header}.${payload}.${signature}` } },
      ),
      env,
    );

  const realFetch = globalThis.fetch;
  globalThis.fetch = async () => ({ ok: true, json: async () => ({ keys: [jwk] }) });
  try {
    for (const bad of ["abc", "1.5", "0", "-1", "10001", "Infinity", ""]) {
      assert.equal((await ask(bad)).status, 400, `partNumber=${bad}`);
    }
    assert.deepEqual(resumed, []);
    const ok = await ask("1");
    assert.equal(ok.status, 200);
    assert.deepEqual(await ok.json(), { partNumber: 1, etag: "etag-1" });
    const maxOk = await ask("10000");
    assert.equal(maxOk.status, 200);
    assert.deepEqual(await maxOk.json(), { partNumber: 10000, etag: "etag-1" });
  } finally {
    globalThis.fetch = realFetch;
  }
});
