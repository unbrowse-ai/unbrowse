import { test } from "node:test";
import assert from "node:assert/strict";
import worker from "../src/worker.js";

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
