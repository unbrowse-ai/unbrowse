// A token naming a kid GitHub doesn't publish is refused from the cached keys: the
// claims are read before the signature is checked, so a fresh invented kid on every
// request must not turn into a fresh fetch of GitHub's JWKS on every request.
import assert from "node:assert/strict";
import test from "node:test";
import worker from "../src/worker.js";

const b64url = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");

function tokenNaming(kid) {
  const header = b64url({ alg: "RS256", kid });
  const payload = b64url({
    iss: "https://token.actions.githubusercontent.com",
    aud: "unbrowse-ci-artifacts",
    repository: "unbrowse-ai/unbrowse",
    exp: Math.floor(Date.now() / 1000) + 3600,
  });
  return `${header}.${payload}.AAAA`;
}

test("an invented kid is refused without refetching the JWKS every time", async () => {
  const realFetch = globalThis.fetch;
  let fetches = 0;
  globalThis.fetch = async () => {
    fetches++;
    return { ok: true, json: async () => ({ keys: [{ kid: "published" }] }) };
  };
  try {
    for (const kid of ["invented-1", "invented-2", "invented-3"]) {
      const request = new Request("https://artifacts.example/v1/list?prefix=summary/", {
        headers: { authorization: `Bearer ${tokenNaming(kid)}` },
      });
      const answer = await worker.fetch(request, { ARTIFACTS: {} });
      assert.equal(answer.status, 401, kid);
    }
    assert.equal(fetches, 1, "the first request fills the cache; the rest are refused from it");
  } finally {
    globalThis.fetch = realFetch;
  }
});
