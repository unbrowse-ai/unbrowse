import assert from "node:assert/strict";
import test from "node:test";
import worker from "../../../unbrowse-ci-artifacts/src/worker.js";

const b64url = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
const at = (token) =>
  new Request("https://artifacts.example/v1/list?prefix=runs/1/", {
    headers: { authorization: `Bearer ${token}` },
  });

test("a JWT whose header or payload is JSON null is unauthorized, not a crash", async () => {
  const env = { ARTIFACTS: {} };
  // bnVsbA is base64url for the literal `null`, which JSON.parse accepts.
  assert.equal((await worker.fetch(at("bnVsbA.bnVsbA.sig"), env)).status, 401);
  const header = b64url({ alg: "RS256", kid: "x" });
  assert.equal((await worker.fetch(at(`${header}.bnVsbA.sig`), env)).status, 401);
  assert.equal((await worker.fetch(at(`bnVsbA.${b64url({ iss: "x" })}.sig`), env)).status, 401);
});
