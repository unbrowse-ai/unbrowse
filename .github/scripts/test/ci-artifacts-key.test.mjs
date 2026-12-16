import { test } from "node:test";
import assert from "node:assert/strict";
import worker from "../../../unbrowse-ci-artifacts/src/worker.js";

const env = { ARTIFACTS: { get: async () => null } };

test("a malformed percent-encoding in an object key is refused, not thrown", async () => {
  for (const key of ["%", "%E0%A4%A", "summary/%zz"]) {
    const res = await worker.fetch(new Request(`https://artifacts.example/v1/objects/${key}`), env);
    assert.equal(res.status, 400, key);
    assert.deepEqual(await res.json(), { error: "invalid key" });
  }
});

test("a well-formed summary key still reaches the bucket", async () => {
  const res = await worker.fetch(new Request("https://artifacts.example/v1/objects/summary/coverage.json"), env);
  assert.equal(res.status, 404);
});

test("a valid encoded summary key is decoded once and returned as bytes", async () => {
  const keys = [];
  const bucket = { async get(key) { keys.push(key); return { body: new Uint8Array([0, 255]) }; } };
  const res = await worker.fetch(new Request("https://artifacts.example/v1/objects/summary%2Fok.bin"),
    { ARTIFACTS: bucket });
  assert.deepEqual(keys, ["summary/ok.bin"]);
  assert.equal(res.status, 200);
  assert.equal(res.headers.get("content-type"), "application/octet-stream");
  assert.deepEqual(new Uint8Array(await res.arrayBuffer()), new Uint8Array([0, 255]));
});
