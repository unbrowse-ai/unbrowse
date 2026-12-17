import assert from "node:assert/strict";
import { test } from "node:test";
import worker from "../../../unbrowse-ci-artifacts/src/worker.js";

// A made-up RSA public key, private half thrown away: the worker only needs a key it can
// import from the JWKS, so the request reaches the signature decode.
const JWK = {
  kty: "RSA",
  alg: "RS256",
  use: "sig",
  kid: "test-kid",
  n: "2xFYQuQxakjDHQyyJldqOQuSqAtxz449OCwCJa5zDXJPqJnttxQJ3A-WkZaLUPXCrVJOBGUeRF9r4UT3_EG-kX0E2JKVfxZI5BoRUHm1ng82FzO9yaTBwoGc0fFr05qX3iSoU65C6me_F2GNSs4RYtobsus0wzqdB4SUYoLlZ_sbd69YgEEeYICu1wtd2lYLpbhFuN1wAjI7pr3qCUR0IL5Vzb07iTkLeuJAvPaESq9TY-xeKg8rdiz0C7BepqqF_6mqnkavM8Gzh1O60Xpi5eGBqdWS0f735IFgbCqtkDyJ4_Z99qNeJhOBSABmTq_L4zq0P9A_dSeNfu-m8-VzXw",
  e: "AQAB",
};
const segment = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");

test("a signature segment that is not base64url is unauthorized, not a crash", async () => {
  const realFetch = globalThis.fetch;
  globalThis.fetch = async () => ({ ok: true, json: async () => ({ keys: [JWK] }) });
  try {
    const header = segment({ alg: "RS256", kid: "test-kid" });
    const payload = segment({
      iss: "https://token.actions.githubusercontent.com",
      aud: "unbrowse-ci-artifacts",
      repository: "unbrowse-ai/unbrowse",
      exp: Math.floor(Date.now() / 1000) + 3600,
      run_id: "1",
    });
    const ask = (signature) =>
      worker.fetch(
        new Request("https://artifacts.example/v1/list?prefix=summary/", {
          headers: { Authorization: `Bearer ${header}.${payload}.${signature}` },
        }),
        { ARTIFACTS: {} },
      );
    for (const signature of ["!!!", "a", "ab=c=d"]) {
      assert.equal((await ask(signature)).status, 401, signature);
    }
    // A signature that decodes but does not verify is still refused the same way.
    assert.equal((await ask(Buffer.alloc(256).toString("base64url"))).status, 401);
  } finally {
    globalThis.fetch = realFetch;
  }
});
