import assert from "node:assert/strict";
import test from "node:test";
import worker from "../src/worker.js";

const b64url = (bytes) =>
  Buffer.from(bytes).toString("base64").replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");

async function harness() {
  const pair = await crypto.subtle.generateKey(
    { name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" },
    true,
    ["sign", "verify"],
  );
  const jwk = { ...(await crypto.subtle.exportKey("jwk", pair.publicKey)), kid: "test-key", alg: "RS256", use: "sig" };
  globalThis.fetch = async () => Response.json({ keys: [jwk] });
  const enc = new TextEncoder();
  const header = b64url(enc.encode(JSON.stringify({ alg: "RS256", kid: "test-key", typ: "JWT" })));
  const payload = b64url(
    enc.encode(
      JSON.stringify({
        iss: "https://token.actions.githubusercontent.com",
        aud: "unbrowse-ci-artifacts",
        repository: "unbrowse-ai/unbrowse",
        exp: Math.floor(Date.now() / 1000) + 600,
        run_id: "123",
        event_name: "push",
        ref: "refs/heads/staging",
      }),
    ),
  );
  const sig = await crypto.subtle.sign("RSASSA-PKCS1-v1_5", pair.privateKey, enc.encode(`${header}.${payload}`));
  const token = `${header}.${payload}.${b64url(new Uint8Array(sig))}`;
  const completed = [];
  const env = {
    ARTIFACTS: {
      resumeMultipartUpload: (key, uploadId) => ({
        complete: async (parts) => completed.push({ key, uploadId, parts }),
      }),
    },
  };
  const complete = (body) =>
    worker.fetch(
      new Request("https://artifacts.example/v1/multipart/complete?key=runs/123/file.bin&uploadId=up-1", {
        method: "POST",
        headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
        body,
      }),
      env,
    );
  return { complete, completed };
}

test("a multipart completion whose parts are not a list of numbered etags is a 400, not a crash", async () => {
  const { complete, completed } = await harness();
  for (const body of [
    "not json",
    "null",
    JSON.stringify({}),
    JSON.stringify({ parts: "one" }),
    JSON.stringify({ parts: [] }),
    JSON.stringify({ parts: [{ partNumber: 1, etag: "  " }] }),
    JSON.stringify({ parts: Array.from({ length: 10_001 }, (_, i) => ({ partNumber: i + 1, etag: "a" })) }),
    JSON.stringify({ parts: [{ partNumber: 1 }] }),
    JSON.stringify({ parts: [{ partNumber: 0, etag: "a" }] }),
    JSON.stringify({ parts: [{ partNumber: 10_001, etag: "a" }] }),
    JSON.stringify({ parts: [{ partNumber: 1.5, etag: "a" }] }),
    JSON.stringify({ parts: [{ partNumber: 1, etag: "" }] }),
    JSON.stringify({
      parts: [
        { partNumber: 1, etag: "a" },
        { partNumber: 1, etag: "b" },
      ],
    }),
    JSON.stringify({
      parts: [
        { partNumber: 2, etag: "b" },
        { partNumber: 1, etag: "a" },
      ],
    }),
  ]) {
    const res = await complete(body);
    assert.equal(res.status, 400, body);
  }
  assert.deepEqual(completed, [], "R2 is never asked to complete a malformed list");

  const ok = await complete(
    JSON.stringify({
      parts: [
        { partNumber: 1, etag: "a" },
        { partNumber: 2, etag: "b" },
      ],
    }),
  );
  assert.equal(ok.status, 200);
  assert.equal(completed.length, 1);
  assert.deepEqual(completed[0].parts, [
    { partNumber: 1, etag: "a" },
    { partNumber: 2, etag: "b" },
  ]);
});
